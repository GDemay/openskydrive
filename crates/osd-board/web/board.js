// The board page. The app calls `window.board.apply(message)` with one JSON message at a
// time and gets each answer through the `board` message handler.
//
// What the model wrote is never run: text goes in with textContent; diagrams, formulas and
// code are drawn from their source by Mermaid (strict security level), KaTeX (trust off,
// size and macro limits) and highlight.js, whose output escapes the source text. The page's
// policy forbids any script but these files.
'use strict';

(() => {
  const CHALK = '#f3f0e6';
  const YELLOW = '#f5e07a';
  const BLUE = '#8fcdf1';
  const PINK = '#f2a7c5';
  const GREEN = '#a9e5a0';
  const SLATE = '#1d3529';
  const HAND = 'Kalam, "Chalkboard SE", "Comic Sans MS", sans-serif';
  // Matches --fade in board.css, with a little slack for the last frame.
  const FADE_MS = 220;
  // A diagram's strokes start one after another over this long; past the cap they all just
  // appear, so a dense diagram does not take long to draw or cost many animations.
  const DRAW_SPREAD_MS = 900;
  const STROKE_MS = 420;
  const MAX_ANIMATED = 400;
  const BLOCK_DELAY_MS = 250;
  // How much larger than Mermaid made it a diagram may be drawn.
  const DIAGRAM_GROWTH = 1.8;

  const post = (payload) => {
    try {
      window.webkit.messageHandlers.board.postMessage(JSON.stringify(payload));
    } catch (_) {
      // Opened outside the app: nobody to answer.
    }
  };

  const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

  const make = (tag, className) => {
    const node = document.createElement(tag);
    if (className) node.className = className;
    return node;
  };

  const describeError = (error) => {
    const text = (error && (error.message || error.str)) || String(error);
    return String(text).slice(0, 600);
  };

  let page = null;
  let diagramCount = 0;
  let queue = Promise.resolve();

  function initMermaid() {
    const scale = ['#2e5547', '#24405a', '#43304a', '#4a4423', '#2b4b4b', '#4a2f2f'];
    const themeVariables = {
      darkMode: true,
      background: SLATE,
      fontFamily: HAND,
      fontSize: '18px',
      primaryColor: '#25443a',
      primaryTextColor: CHALK,
      primaryBorderColor: CHALK,
      secondaryColor: '#24405a',
      secondaryTextColor: CHALK,
      secondaryBorderColor: BLUE,
      tertiaryColor: '#43304a',
      tertiaryTextColor: CHALK,
      tertiaryBorderColor: PINK,
      mainBkg: '#25443a',
      nodeBorder: CHALK,
      nodeTextColor: CHALK,
      lineColor: CHALK,
      textColor: CHALK,
      titleColor: YELLOW,
      edgeLabelBackground: SLATE,
      clusterBkg: 'rgba(255, 255, 255, 0.04)',
      clusterBorder: GREEN,
      noteBkgColor: '#3a3a20',
      noteTextColor: YELLOW,
      noteBorderColor: YELLOW,
      actorBkg: '#25443a',
      actorBorder: CHALK,
      actorTextColor: CHALK,
      actorLineColor: 'rgba(243, 240, 230, 0.6)',
      signalColor: CHALK,
      signalTextColor: CHALK,
      labelBoxBkgColor: '#25443a',
      labelBoxBorderColor: CHALK,
      labelTextColor: CHALK,
      loopTextColor: CHALK,
      activationBkgColor: '#2e5547',
      activationBorderColor: CHALK,
      sequenceNumberColor: SLATE,
      attributeBackgroundColorOdd: '#22402f',
      attributeBackgroundColorEven: '#1f3a2b',
    };
    for (let index = 0; index < 12; index += 1) {
      themeVariables[`cScale${index}`] = scale[index % scale.length];
      themeVariables[`cScaleLabel${index}`] = CHALK;
    }
    mermaid.initialize({
      startOnLoad: false,
      securityLevel: 'strict',
      look: 'handDrawn',
      handDrawnSeed: 3,
      theme: 'base',
      themeVariables,
      fontFamily: HAND,
      htmlLabels: false,
      suppressErrorRendering: true,
      // Keys a diagram's own `%%{init}%%` or front matter may not change: Mermaid's defaults,
      // plus everything that keeps labels as plain SVG text and the look ours.
      secure: [
        'secure', 'securityLevel', 'startOnLoad', 'maxTextSize', 'suppressErrorRendering', 'maxEdges',
        'htmlLabels', 'themeCSS', 'themeVariables', 'fontFamily',
      ],
      flowchart: { htmlLabels: false, padding: 12 },
      sequence: { mirrorActors: false },
    });
  }

  // --- Blocks ---------------------------------------------------------------------------

  async function renderMermaid(block) {
    // parse throws with the parser's message, which goes back to the model as it is.
    await mermaid.parse(block.code);
    diagramCount += 1;
    const { svg } = await mermaid.render(`diagram-${diagramCount}`, block.code);
    const holder = make('div', 'block diagram');
    // Mermaid's own output, sanitised by it in strict mode; the policy blocks any script.
    holder.innerHTML = svg;
    // Mermaid sizes a diagram to its text; a small one may grow to fill the column, within
    // reason, so it reads from across the room.
    const drawing = holder.querySelector('svg');
    const natural = drawing ? parseFloat(drawing.style.maxWidth) || drawing.viewBox.baseVal.width : 0;
    if (drawing && natural > 0) {
      drawing.style.maxWidth = `${natural * DIAGRAM_GROWTH}px`;
      drawing.setAttribute('width', '100%');
      drawing.removeAttribute('height');
    }
    return holder;
  }

  function renderMath(block) {
    const holder = make('div', 'block math');
    katex.render(block.tex, holder, {
      displayMode: true,
      throwOnError: true,
      trust: false,
      strict: 'ignore',
      maxSize: 10,
      maxExpand: 200,
      output: 'html',
    });
    return holder;
  }

  function renderCode(block) {
    const pre = make('pre', 'block code');
    const code = make('code');
    const language = block.lang && hljs.getLanguage(block.lang) ? block.lang : null;
    if (language) {
      // highlight.js escapes the source; only its own spans are markup.
      code.innerHTML = hljs.highlight(block.text, { language, ignoreIllegals: true }).value;
    } else {
      code.textContent = block.text;
    }
    pre.appendChild(code);
    return pre;
  }

  function renderBullets(items) {
    const list = make('ul', 'block bullets');
    items.forEach((item, index) => {
      const point = make('li');
      point.textContent = item;
      point.style.animationDelay = `${index * 140}ms`;
      list.appendChild(point);
    });
    return list;
  }

  function renderText(text, className) {
    const holder = make('div', `block ${className}`);
    if (className === 'note') {
      const words = make('span');
      words.textContent = text;
      holder.appendChild(words);
    } else {
      holder.textContent = text;
    }
    holder.style.setProperty('--wipe', `${Math.min(1400, Math.max(300, text.length * 16))}ms`);
    return holder;
  }

  async function renderBlock(block) {
    switch (block.type) {
      case 'mermaid': return renderMermaid(block);
      case 'math': return renderMath(block);
      case 'code': return renderCode(block);
      case 'bullets': return renderBullets(block.items);
      case 'text': return renderText(block.text, 'text');
      case 'note': return renderText(block.text, 'note');
      default: throw new Error(`unknown block type ${String(block.type).slice(0, 20)}`);
    }
  }

  // What is shown when a block cannot be drawn as asked.
  function fallbackBlock(block) {
    if (block.type === 'mermaid' && Array.isArray(block.fallback) && block.fallback.length > 0) {
      return renderBullets(block.fallback);
    }
    const source = make('pre', 'block raw-source');
    source.textContent = block.code || block.tex || block.text || '';
    return source;
  }

  // --- Drawing on -----------------------------------------------------------------------

  // Makes every stroke in `svg` draw itself, one after another, starting after `delay` ms.
  function drawOn(svg, delay) {
    const shapes = Array.from(svg.querySelectorAll('path, line, polyline, polygon, rect, circle, ellipse'));
    const animated = shapes.slice(0, MAX_ANIMATED);
    animated.forEach((shape, index) => {
      let length = 0;
      try {
        length = shape.getTotalLength();
      } catch (_) {
        length = 0;
      }
      if (!(length > 0) || !Number.isFinite(length)) return;
      const start = delay + (index / Math.max(1, animated.length)) * DRAW_SPREAD_MS;
      shape.style.strokeDasharray = `${length} ${length}`;
      shape.style.strokeDashoffset = `${length}`;
      shape.style.setProperty('--draw', `${STROKE_MS}ms`);
      shape.style.animationDelay = `${start}ms`;
      shape.classList.add('draw-on');
      // Dashed lines get their own dashes back once drawn.
      shape.addEventListener('animationend', () => {
        shape.style.strokeDasharray = '';
        shape.style.strokeDashoffset = '';
        shape.classList.remove('draw-on');
      }, { once: true });
    });
    svg.querySelectorAll('text, foreignObject').forEach((label) => {
      label.classList.add('fade-on');
      label.style.animationDelay = `${delay + DRAW_SPREAD_MS * 0.5}ms`;
    });
  }

  // A rough chalk outline around `holder`, drawn on, in its own SVG layer.
  function roughBox(holder, className, colour, shape) {
    const width = holder.offsetWidth;
    const height = holder.offsetHeight;
    if (width < 4 || height < 4) return null;
    const svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    if (className) svg.setAttribute('class', className);
    svg.setAttribute('viewBox', `0 0 ${width} ${height}`);
    const pen = rough.svg(svg);
    const options = { stroke: colour, strokeWidth: 2, roughness: 1.6, bowing: 1.2 };
    const node = shape === 'ellipse'
      ? pen.ellipse(width / 2, height / 2, width - 4, height - 4, options)
      : pen.rectangle(2, 2, width - 4, height - 4, options);
    svg.appendChild(node);
    holder.appendChild(svg);
    return svg;
  }

  function drawUnderline() {
    const { underline, title } = page;
    while (underline.firstChild) underline.removeChild(underline.firstChild);
    const width = Math.min(title.scrollWidth, title.clientWidth);
    if (width < 4) return;
    // Under the title, wherever the pinned frame makes the heading end.
    underline.style.top = `${title.offsetTop + title.offsetHeight - 4}px`;
    underline.setAttribute('viewBox', `0 0 ${page.heading.clientWidth} 14`);
    const pen = rough.svg(underline);
    underline.appendChild(pen.line(0, 7, width, 9, { stroke: YELLOW, strokeWidth: 2.2, roughness: 1.4 }));
    drawOn(underline, 80);
  }

  // Resolves with the milliseconds from `start` to the next animation frame: the frame that
  // first paints the new step. A page that is not painting (a hidden window) gives null.
  function firstFrame(start) {
    return new Promise((resolve) => {
      let isDone = false;
      const finish = (value) => {
        if (!isDone) {
          isDone = true;
          resolve(value);
        }
      };
      requestAnimationFrame(() => finish(performance.now() - start));
      setTimeout(() => finish(null), 1000);
    });
  }

  // --- Actions --------------------------------------------------------------------------

  const stepCount = () => page.steps.querySelectorAll(':scope > .step').length;

  function reply(message, fields) {
    return { kind: 'reply', id: message.id, ok: true, steps: stepCount(), ...fields };
  }

  function setFrame(frame) {
    const { board } = page;
    board.style.left = `${frame.x}px`;
    board.style.top = `${frame.y}px`;
    board.style.width = `${frame.width}px`;
    board.style.height = `${frame.height}px`;
    // A step taller than its column would be split across two; diagrams are kept shorter.
    page.steps.style.setProperty('--steps-height', `${page.steps.clientHeight}px`);
  }

  function unfocus() {
    page.steps.classList.remove('has-focus');
    page.steps.querySelectorAll('.step').forEach((step) => {
      step.classList.remove('focused');
      step.querySelectorAll('.step-mark').forEach((mark) => mark.remove());
    });
  }

  function emptyBoard() {
    unfocus();
    while (page.steps.firstChild) page.steps.removeChild(page.steps.firstChild);
  }

  // Chalk dots that pulse while a lesson is being written; the first step replaces them.
  function showThinking() {
    const holder = make('div', 'thinking');
    for (let index = 0; index < 3; index += 1) {
      const dot = make('span', 'thinking-dot');
      dot.style.animationDelay = `${index * 180}ms`;
      holder.appendChild(dot);
    }
    page.steps.appendChild(holder);
  }

  function hideThinking() {
    page.steps.querySelectorAll(':scope > .thinking').forEach((holder) => holder.remove());
  }

  // The paused frame pinned in the board's top corner. It comes from the app's own screen
  // capture as a JPEG data URL; anything else is refused, and the policy allows only data:
  // images besides the page's own.
  function setPin(pin) {
    const holder = page.pin;
    while (holder.firstChild) holder.removeChild(holder.firstChild);
    const isPin = pin && typeof pin.src === 'string' && pin.src.startsWith('data:image/jpeg;base64,')
      && Number.isFinite(pin.height) && pin.height > 0;
    holder.classList.toggle('shown', Boolean(isPin));
    if (!isPin) return;
    const image = make('img');
    image.alt = '';
    image.src = pin.src;
    image.style.height = `${pin.height}px`;
    holder.appendChild(image);
    const frame = roughBoxLater(holder);
    if (frame) drawOn(frame, 0);
  }

  // The rough outline around the pin, once the picture has a size.
  function roughBoxLater(holder) {
    const image = holder.querySelector('img');
    if (image && !image.complete) {
      image.addEventListener('load', () => {
        const frame = roughBox(holder, 'pin-frame', CHALK, 'rectangle');
        if (frame) drawOn(frame, 0);
      }, { once: true });
      return null;
    }
    return roughBox(holder, 'pin-frame', CHALK, 'rectangle');
  }

  async function addStep(message, start) {
    const step = make('div', 'step');
    const number = make('span', 'step-number');
    number.textContent = String(message.step);
    step.appendChild(number);
    const outcomes = [];
    let isRefused = false;
    for (const block of message.blocks) {
      try {
        step.appendChild(await renderBlock(block));
        outcomes.push({ ok: true });
      } catch (error) {
        const text = describeError(error);
        if (block.type === 'mermaid' && !message.lastTry) {
          isRefused = true;
          outcomes.push({ ok: false, fellBack: false, error: text });
        } else {
          step.appendChild(fallbackBlock(block));
          outcomes.push({ ok: false, fellBack: true, error: text });
        }
      }
    }
    if (isRefused) {
      return reply(message, { ok: false, error: 'a block could not be drawn', blocks: outcomes });
    }
    unfocus();
    hideThinking();
    step.classList.add('reveal');
    page.steps.appendChild(step);
    Array.from(step.children).forEach((holder, index) => {
      const delay = index * BLOCK_DELAY_MS;
      holder.style.animationDelay = `${delay}ms`;
      if (holder.classList.contains('diagram')) {
        const svg = holder.querySelector('svg');
        if (svg) drawOn(svg, delay);
      } else if (holder.classList.contains('note')) {
        const box = roughBox(holder, null, YELLOW, 'rectangle');
        if (box) drawOn(box, delay);
      }
    });
    page.steps.scrollLeft = page.steps.scrollWidth;
    const firstStrokeMs = await firstFrame(start);
    return reply(message, { blocks: outcomes, firstStrokeMs });
  }

  async function handle(message, start) {
    switch (message.action) {
      case 'open': {
        setFrame(message.frame);
        emptyBoard();
        setPin(message.pin);
        page.title.textContent = message.title;
        document.body.classList.add('shown');
        drawUnderline();
        if (message.thinking === true) showThinking();
        if (Array.isArray(message.blocks) && message.blocks.length > 0) return addStep(message, start);
        return reply(message, {});
      }
      case 'add':
        return addStep(message, start);
      case 'focus': {
        const steps = page.steps.querySelectorAll(':scope > .step');
        const step = steps[message.step - 1];
        if (!step) return reply(message, { ok: false, error: `there is no step ${message.step}` });
        unfocus();
        page.steps.classList.add('has-focus');
        step.classList.add('focused');
        const mark = roughBox(step, 'step-mark', PINK, 'rectangle');
        if (mark) drawOn(mark, 0);
        step.scrollIntoView({ block: 'nearest', inline: 'nearest' });
        return reply(message, {});
      }
      case 'back': {
        const steps = page.steps.querySelectorAll(':scope > .step');
        if (steps.length > 0) steps[steps.length - 1].remove();
        unfocus();
        return reply(message, {});
      }
      case 'clear':
        emptyBoard();
        return reply(message, {});
      case 'close':
        document.body.classList.remove('shown');
        await sleep(FADE_MS);
        emptyBoard();
        setPin(null);
        return reply(message, {});
      case 'reset':
        document.body.classList.remove('shown');
        emptyBoard();
        setPin(null);
        return reply(message, {});
      default:
        return reply(message, { ok: false, error: 'unknown action' });
    }
  }

  // Messages are handled one at a time, in the order they came.
  function apply(message) {
    const start = performance.now();
    queue = queue
      .then(() => handle(message, start))
      .then(
        (answer) => post(answer),
        (error) => post({ kind: 'reply', id: message.id, ok: false, error: describeError(error), steps: stepCount() }),
      );
  }

  async function start() {
    page = {
      board: document.getElementById('board'),
      heading: document.getElementById('heading'),
      title: document.getElementById('title'),
      underline: document.getElementById('underline'),
      pin: document.getElementById('pin'),
      steps: document.getElementById('steps'),
    };
    initMermaid();
    // Mermaid measures labels as it lays out, so the chalk font must be there first.
    const fonts = Promise.all([document.fonts.load('400 20px Kalam'), document.fonts.load('700 20px Kalam')]);
    await Promise.race([fonts.catch(() => null), sleep(1500)]);
    // The first diagram of each kind pays for setting up its parser and layout: pay it now.
    for (const [index, code] of ['flowchart LR\n  a --> b', 'sequenceDiagram\n  a->>b: x'].entries()) {
      try {
        await mermaid.render(`warm-up-${index}`, code);
      } catch (_) {
        // Only a warm-up; a real diagram reports its own errors.
      }
    }
    post({ kind: 'ready' });
  }

  document.addEventListener('securitypolicyviolation', (event) => {
    post({ kind: 'problem', detail: `blocked by the page policy: ${event.violatedDirective} ${event.blockedURI || ''}` });
  });
  window.addEventListener('error', (event) => post({ kind: 'problem', detail: describeError(event.error || event.message) }));
  window.addEventListener('unhandledrejection', (event) => post({ kind: 'problem', detail: describeError(event.reason) }));

  window.board = Object.freeze({ apply });
  document.addEventListener('DOMContentLoaded', () => {
    start().catch((error) => post({ kind: 'problem', detail: describeError(error) }));
  });
})();
