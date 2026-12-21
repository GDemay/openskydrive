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
  // How long the chalk circle around what the pointer is on stays.
  const MARK_MS = 2600;
  // The most boards set aside under closer looks; the app allows fewer.
  const MAX_STASHED = 8;
  // The most characters of a label sent back.
  const MAX_LABEL = 160;
  // A frame's marks are drawn in a box 1000 units wide, whatever size the frame is shown at.
  const FRAME_UNITS = 1000;
  // Each mark starts this long after the one before; its strokes follow one another quickly.
  const MARK_STEP_MS = 320;
  const MARK_STROKE_GAP_MS = 110;
  const MARK_STROKE_MS = 360;
  // The most marks one call draws (the app allows no more) and the longest label.
  const MAX_MARKS = 12;
  const MAX_MARK_TEXT = 60;
  const CHALKS = { white: CHALK, yellow: YELLOW, blue: BLUE, pink: PINK, green: GREEN };
  const SVG_NS = 'http://www.w3.org/2000/svg';
  // Elements in a Mermaid drawing that stand for one node: a flowchart, state, class or ER
  // box (`rough-node` in the hand-drawn look), a mind map or timeline node, a sequence
  // diagram's participant box or message.
  const NODE_SELECTOR = [
    'g.node', 'g.rough-node', 'g.mindmap-node', 'g.timeline-node', 'g[id^="entity-"]',
    'rect.actor-top', 'text.messageText', 'g.note',
  ].join(', ');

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
  // Boards set aside by closer looks, the latest last: each one's title and steps, detached
  // from the page as they were.
  let stashed = [];
  let markTimer = null;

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
    // KaTeX's markup does not read back as the formula; the source is kept for `hit`.
    holder.dataset.source = block.tex;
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

  // The paused frame, shown large. The picture is the app's own capture as a JPEG data URL;
  // anything else is refused. Its marks are drawn once the step is on the board.
  async function renderFrame(block) {
    if (typeof block.src !== 'string' || !block.src.startsWith('data:image/jpeg;base64,')) {
      throw new Error('the frame is not a picture from the app');
    }
    const holder = make('div', 'block frame');
    const image = make('img');
    image.alt = '';
    image.src = block.src;
    holder.appendChild(image);
    await image.decode();
    if (!(image.naturalWidth > 0 && image.naturalHeight > 0)) throw new Error('the frame has no size');
    const svg = document.createElementNS(SVG_NS, 'svg');
    svg.setAttribute('class', 'frame-marks');
    svg.setAttribute('viewBox', `0 0 ${FRAME_UNITS} ${frameHeightUnits(image)}`);
    svg.setAttribute('preserveAspectRatio', 'none');
    holder.appendChild(svg);
    return holder;
  }

  const frameHeightUnits = (image) => (FRAME_UNITS * image.naturalHeight) / image.naturalWidth;

  // Sizes a frame on the board as large as its column and the board's height allow.
  function fitFrame(holder) {
    const image = holder.querySelector('img');
    if (!image || !(image.naturalWidth > 0)) return;
    const width = Math.max(1, holder.parentElement ? holder.parentElement.clientWidth - 48 : image.naturalWidth);
    const height = Math.max(1, page.steps.clientHeight - 70);
    const scale = Math.min(width / image.naturalWidth, height / image.naturalHeight, 1.6);
    const shown = Math.max(1, Math.floor(image.naturalWidth * scale));
    holder.style.width = `${shown}px`;
    image.style.width = `${shown}px`;
  }

  // One mark's chalk, as SVG nodes in the frame's units. Its words are a text node: what the
  // model wrote is only ever text content.
  function markNodes(pen, mark, height) {
    const colour = CHALKS[mark.color] || YELLOW;
    const options = { stroke: colour, strokeWidth: 5, roughness: 1.3, bowing: 1.1 };
    const at = (x, y) => [x * FRAME_UNITS, y * height];
    const [x, y] = at(Number(mark.x), Number(mark.y));
    const nodes = [];
    let words = null;
    switch (mark.kind) {
      case 'arrow': {
        const [x2, y2] = at(Number(mark.x2), Number(mark.y2));
        nodes.push(pen.line(x, y, x2, y2, options));
        const angle = Math.atan2(y2 - y, x2 - x);
        const head = Math.min(42, Math.hypot(x2 - x, y2 - y) * 0.35);
        for (const side of [-1, 1]) {
          const turn = angle + Math.PI - side * 0.5;
          nodes.push(pen.line(x2, y2, x2 + head * Math.cos(turn), y2 + head * Math.sin(turn), options));
        }
        words = { x, y: y + (y2 >= y ? -14 : 34), anchor: x > FRAME_UNITS * 0.7 ? 'end' : 'start' };
        break;
      }
      case 'circle': {
        const radius = Number(mark.r) * FRAME_UNITS;
        nodes.push(pen.ellipse(x, y, radius * 2, radius * 2, options));
        words = { x: x + radius * 0.75, y: y - radius * 0.8, anchor: x > FRAME_UNITS * 0.7 ? 'end' : 'start' };
        break;
      }
      case 'box': {
        const [x2, y2] = at(Number(mark.x2), Number(mark.y2));
        const left = Math.min(x, x2);
        const top = Math.min(y, y2);
        nodes.push(pen.rectangle(left, top, Math.abs(x2 - x), Math.abs(y2 - y), options));
        words = { x: left, y: top > 40 ? top - 12 : Math.max(y, y2) + 34, anchor: 'start' };
        break;
      }
      case 'underline': {
        const [x2] = at(Number(mark.x2), 0);
        nodes.push(pen.line(x, y, x2, y + 3, options));
        words = { x: Math.min(x, x2), y: y + 36, anchor: 'start' };
        break;
      }
      case 'label':
        words = { x, y, anchor: x > FRAME_UNITS * 0.7 ? 'end' : 'start' };
        break;
      default:
        throw new Error(`unknown mark ${String(mark.kind).slice(0, 20)}`);
    }
    if (typeof mark.text === 'string' && mark.text.trim()) {
      const text = document.createElementNS(SVG_NS, 'text');
      text.setAttribute('class', 'frame-label');
      text.setAttribute('x', String(Math.min(FRAME_UNITS - 4, Math.max(4, words.x))));
      text.setAttribute('y', String(Math.min(height - 6, Math.max(30, words.y))));
      text.setAttribute('text-anchor', words.anchor);
      text.setAttribute('fill', colour);
      text.textContent = mark.text.slice(0, MAX_MARK_TEXT);
      nodes.push(text);
    } else if (mark.kind === 'label') {
      throw new Error('a label needs text');
    }
    return nodes;
  }

  // Draws `marks` onto the frame in `holder`, revealed mark by mark and stroke by stroke from
  // `delay` ms on. Says for each mark whether it drew: every stroke has a length and every
  // label a width.
  function drawMarks(holder, marks, delay) {
    const svg = holder.querySelector('svg.frame-marks');
    const image = holder.querySelector('img');
    const list = Array.isArray(marks) ? marks.slice(0, MAX_MARKS) : [];
    if (!svg || !image) return list.map(() => ({ ok: false, error: 'there is no frame to draw on' }));
    const height = frameHeightUnits(image);
    const pen = rough.svg(svg);
    return list.map((mark, index) => {
      const group = document.createElementNS(SVG_NS, 'g');
      group.setAttribute('class', 'frame-mark');
      try {
        const nodes = markNodes(pen, mark, height);
        nodes.forEach((node) => group.appendChild(node));
        svg.appendChild(group);
        const start = delay + index * MARK_STEP_MS;
        let isDrawn = nodes.length > 0;
        let stroke = 0;
        nodes.forEach((node) => {
          if (node.tagName === 'text') {
            isDrawn = isDrawn && node.getComputedTextLength() > 0;
            node.classList.add('fade-on');
            node.style.animationDelay = `${start + stroke * MARK_STROKE_GAP_MS}ms`;
            return;
          }
          node.querySelectorAll('path').forEach((path) => {
            const length = path.getTotalLength();
            if (!(length > 0) || !Number.isFinite(length)) {
              isDrawn = false;
              return;
            }
            path.style.strokeDasharray = `${length} ${length}`;
            path.style.strokeDashoffset = `${length}`;
            path.style.setProperty('--draw', `${MARK_STROKE_MS}ms`);
            path.style.animationDelay = `${start + stroke * MARK_STROKE_GAP_MS}ms`;
            path.classList.add('draw-on');
            path.addEventListener('animationend', () => {
              path.style.strokeDasharray = '';
              path.style.strokeDashoffset = '';
              path.classList.remove('draw-on');
            }, { once: true });
            stroke += 1;
          });
        });
        return isDrawn ? { ok: true } : { ok: false, error: 'it has no size on the frame' };
      } catch (error) {
        group.remove();
        return { ok: false, error: describeError(error) };
      }
    });
  }

  // A frame shown large needs wide columns; the board goes back to its usual columns once
  // no frame is on it.
  function syncFrameLayout() {
    const hasFrame = Boolean(page.steps.querySelector(':scope > .step .block.frame'));
    if (hasFrame === page.steps.classList.contains('has-frame')) return;
    page.steps.classList.toggle('has-frame', hasFrame);
    page.steps.querySelectorAll('.block.frame').forEach(fitFrame);
  }

  async function renderBlock(block) {
    switch (block.type) {
      case 'frame': return renderFrame(block);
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
    // Stretched with its holder: a copy laid out wider for the PDF keeps the box around it.
    svg.setAttribute('preserveAspectRatio', 'none');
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

  // --- Pointing ------------------------------------------------------------------------

  const oneLine = (text) => String(text || '').replace(/\s+/g, ' ').trim().slice(0, MAX_LABEL);
  const firstLine = (text) => oneLine(String(text || '').split('\n').find((line) => line.trim()) || '');
  const isInside = (rect, x, y) => x >= rect.left && x <= rect.right && y >= rect.top && y <= rect.bottom;
  const area = (rect) => rect.width * rect.height;

  // The node elements of a Mermaid drawing.
  function nodeElements(svg) {
    return Array.from(svg.querySelectorAll(NODE_SELECTOR));
  }

  // A node's label: its first text, with wrapped lines joined by spaces.
  function labelOf(node) {
    // A participant's box and its name are siblings.
    const named = node.matches('rect') && node.parentNode ? node.parentNode.querySelector('text') : null;
    const text = named || (node.matches('text') ? node : node.querySelector('text, foreignObject'));
    if (!text) return oneLine(node.textContent);
    const rows = text.querySelectorAll(':scope > tspan');
    if (rows.length > 1) return oneLine(Array.from(rows, (row) => row.textContent).join(' '));
    return oneLine(text.textContent);
  }

  // What is at (x, y), in page pixels: the step and the part of it, and the element to circle.
  function hitAt(x, y) {
    const target = document.elementFromPoint(x, y);
    if (target && page.pin.contains(target)) return { step: 0, kind: 'pin', label: '', element: page.pin };
    if (target && page.heading.contains(target)) {
      return { step: 0, kind: 'title', label: oneLine(page.title.textContent), element: page.title };
    }
    if (!isInside(page.steps.getBoundingClientRect(), x, y)) return null;
    const quiz = page.steps.querySelector(':scope > .quiz');
    if (quiz && isInside(quiz.getBoundingClientRect(), x, y)) {
      const question = quiz.querySelector('.quiz-question');
      return { step: 0, kind: 'quiz', label: oneLine(question ? question.textContent : ''), element: quiz };
    }
    const steps = Array.from(page.steps.querySelectorAll(':scope > .step'));
    const index = steps.findIndex((step) => isInside(step.getBoundingClientRect(), x, y));
    if (index < 0) return null;
    const step = steps[index];
    const number = index + 1;
    const block = Array.from(step.querySelectorAll(':scope > .block'))
      .find((holder) => isInside(holder.getBoundingClientRect(), x, y));
    if (!block) return { step: number, kind: 'step', label: '', element: step };
    if (block.classList.contains('frame')) return { step: number, kind: 'frame', label: '', element: block };
    if (block.classList.contains('diagram')) {
      const svg = block.querySelector('svg');
      // The smallest node around the point: a box inside a group box is the one meant.
      const nodes = svg ? nodeElements(svg)
        .map((node) => ({ node, rect: node.getBoundingClientRect() }))
        .filter(({ rect }) => rect.width > 0 && isInside(rect, x, y))
        .sort((a, b) => area(a.rect) - area(b.rect)) : [];
      if (nodes.length > 0) return { step: number, kind: 'node', label: labelOf(nodes[0].node), element: nodes[0].node };
      return { step: number, kind: 'diagram', label: '', element: block };
    }
    if (block.classList.contains('bullets')) {
      const item = Array.from(block.children).find((point) => isInside(point.getBoundingClientRect(), x, y));
      return item
        ? { step: number, kind: 'item', label: oneLine(item.textContent), element: item }
        : { step: number, kind: 'item', label: firstLine(block.textContent), element: block };
    }
    if (block.classList.contains('math')) {
      return { step: number, kind: 'math', label: firstLine(block.dataset.source), element: block };
    }
    if (block.classList.contains('code')) return { step: number, kind: 'code', label: firstLine(block.textContent), element: block };
    if (block.classList.contains('note')) return { step: number, kind: 'note', label: firstLine(block.textContent), element: block };
    return { step: number, kind: 'text', label: firstLine(block.textContent), element: block };
  }

  // A chalk circle around `element` for a moment, so the person sees what was understood.
  function mark(element) {
    const layer = page.marks;
    clearTimeout(markTimer);
    while (layer.firstChild) layer.removeChild(layer.firstChild);
    layer.classList.remove('fading');
    const rect = element.getBoundingClientRect();
    if (rect.width < 1 || rect.height < 1) return;
    const pen = rough.svg(layer);
    const ring = pen.ellipse(rect.left + rect.width / 2, rect.top + rect.height / 2, rect.width + 28, rect.height + 22, {
      stroke: YELLOW, strokeWidth: 2.6, roughness: 1.5, bowing: 1.4,
    });
    layer.appendChild(ring);
    drawOn(ring, 0);
    markTimer = setTimeout(() => {
      layer.classList.add('fading');
      markTimer = setTimeout(() => {
        while (layer.firstChild) layer.removeChild(layer.firstChild);
        layer.classList.remove('fading');
      }, 400);
    }, MARK_MS);
  }

  function clearMark() {
    clearTimeout(markTimer);
    while (page.marks.firstChild) page.marks.removeChild(page.marks.firstChild);
  }

  // Every diagram node on the board, with its centre: for checks and measurements.
  function listNodes() {
    const found = [];
    page.steps.querySelectorAll(':scope > .step').forEach((step, index) => {
      step.querySelectorAll('.diagram svg').forEach((svg) => {
        nodeElements(svg).forEach((node) => {
          const rect = node.getBoundingClientRect();
          if (rect.width <= 0 || rect.height <= 0) return;
          found.push({ step: index + 1, x: rect.left + rect.width / 2, y: rect.top + rect.height / 2, label: labelOf(node) });
        });
      });
    });
    return found;
  }

  // --- Closer looks, quiz and the PDF copy ---------------------------------------------

  function stash() {
    hideThinking();
    const kept = document.createDocumentFragment();
    const scroll = page.steps.scrollLeft;
    const hasFocus = page.steps.classList.contains('has-focus');
    while (page.steps.firstChild) kept.appendChild(page.steps.firstChild);
    stashed.push({ title: page.title.textContent, kept, scroll, hasFocus });
  }

  function unstash() {
    const level = stashed.pop();
    clearMark();
    emptyBoard();
    page.title.textContent = level.title;
    page.steps.appendChild(level.kept);
    page.steps.classList.toggle('has-focus', level.hasFocus);
    page.steps.scrollLeft = level.scroll;
    drawUnderline();
  }

  function removeQuiz() {
    page.steps.querySelectorAll(':scope > .quiz').forEach((card) => card.remove());
  }

  function showQuiz(message) {
    const current = page.steps.querySelector(':scope > .quiz');
    const isSame = current && current.dataset.number === String(message.number);
    if (isSame && typeof message.answer === 'string') {
      // The answer is added under the question already shown.
      current.querySelectorAll('.quiz-answer, .quiz-frame').forEach((part) => part.remove());
      current.appendChild(quizAnswer(message.answer));
      // The card grew: its frame is drawn again around all of it.
      const frame = roughBox(current, 'quiz-frame', PINK, 'rectangle');
      if (frame) drawOn(frame, 0);
      current.scrollIntoView({ block: 'nearest', inline: 'nearest' });
      return;
    }
    removeQuiz();
    unfocus();
    const card = make('div', 'quiz reveal');
    card.dataset.number = String(message.number);
    const head = make('div', 'quiz-head');
    head.textContent = `Question ${message.number} of ${message.total}`;
    const question = make('div', 'quiz-question');
    question.textContent = message.question;
    question.style.setProperty('--wipe', `${Math.min(1400, Math.max(300, String(message.question).length * 16))}ms`);
    card.append(head, question);
    if (typeof message.answer === 'string') card.appendChild(quizAnswer(message.answer));
    page.steps.appendChild(card);
    const box = roughBox(card, 'quiz-frame', PINK, 'rectangle');
    if (box) drawOn(box, 0);
    card.scrollIntoView({ block: 'nearest', inline: 'nearest' });
  }

  function quizAnswer(text) {
    const answer = make('div', 'quiz-answer reveal-answer');
    answer.textContent = text;
    return answer;
  }

  // A copy of a step or card as it looks once drawn, with nothing left mid-animation.
  function settledCopy(node) {
    const copy = node.cloneNode(true);
    copy.classList.remove('reveal', 'focused');
    copy.querySelectorAll('.step-mark').forEach((markLayer) => markLayer.remove());
    copy.querySelectorAll('.draw-on, .fade-on').forEach((part) => part.classList.remove('draw-on', 'fade-on'));
    copy.querySelectorAll('[style]').forEach((part) => {
      part.style.strokeDasharray = '';
      part.style.strokeDashoffset = '';
      part.style.animationDelay = '';
    });
    return copy;
  }

  // Lays the whole board out below the visible page, one step under another, and resolves
  // with where that copy is, in page pixels.
  async function layOutSheet() {
    removeSheet();
    const sheet = make('div', 'sheet');
    const title = make('h1', 'sheet-title');
    title.textContent = page.title.textContent;
    sheet.appendChild(title);
    page.steps.querySelectorAll(':scope > .step, :scope > .quiz').forEach((node) => sheet.appendChild(settledCopy(node)));
    document.documentElement.classList.add('printing');
    document.body.appendChild(sheet);
    await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
    await sleep(60);
    const rect = sheet.getBoundingClientRect();
    return { x: rect.left + window.scrollX, y: rect.top + window.scrollY, width: rect.width, height: rect.height };
  }

  function removeSheet() {
    document.querySelectorAll('body > .sheet').forEach((sheet) => sheet.remove());
    document.documentElement.classList.remove('printing');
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
        // A frame that cannot be shown has nothing to fall back to.
        if ((block.type === 'mermaid' && !message.lastTry) || block.type === 'frame') {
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
    removeQuiz();
    step.classList.add('reveal');
    page.steps.appendChild(step);
    // A frame is sized and marked once it is in its column, so lengths and sizes are real.
    let markOutcomes;
    message.blocks.forEach((block, index) => {
      const holder = step.children[index + 1];
      if (block.type !== 'frame' || !holder || !holder.classList.contains('frame')) return;
      syncFrameLayout();
      fitFrame(holder);
      markOutcomes = drawMarks(holder, block.marks, BLOCK_DELAY_MS + 200);
    });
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
    return reply(message, markOutcomes ? { blocks: outcomes, marks: markOutcomes, firstStrokeMs } : { blocks: outcomes, firstStrokeMs });
  }

  // More marks on the frame that is the board's last step.
  async function addMarks(message, start) {
    const steps = page.steps.querySelectorAll(':scope > .step');
    const last = steps[steps.length - 1];
    const holder = last ? last.querySelector('.block.frame') : null;
    if (!holder) return reply(message, { ok: false, error: 'the last step is not a frame' });
    unfocus();
    removeQuiz();
    const marks = drawMarks(holder, message.marks, 0);
    last.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    const firstStrokeMs = await firstFrame(start);
    return reply(message, { marks, firstStrokeMs });
  }

  async function handle(message, start) {
    const answer = await handleAction(message, start);
    syncFrameLayout();
    return answer;
  }

  async function handleAction(message, start) {
    switch (message.action) {
      case 'open': {
        setFrame(message.frame);
        stashed = [];
        clearMark();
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
      case 'marks':
        return addMarks(message, start);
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
        stashed = [];
        clearMark();
        removeSheet();
        emptyBoard();
        setPin(null);
        return reply(message, {});
      case 'reset':
        document.body.classList.remove('shown');
        stashed = [];
        clearMark();
        removeSheet();
        emptyBoard();
        setPin(null);
        return reply(message, {});
      case 'hit': {
        const found = hitAt(Number(message.x), Number(message.y));
        if (!found) return reply(message, { hit: null });
        mark(found.element);
        return reply(message, { hit: { step: found.step, kind: found.kind, label: found.label } });
      }
      case 'nodes':
        return reply(message, { nodes: listNodes() });
      case 'drill': {
        if (stashed.length >= MAX_STASHED) return reply(message, { ok: false, error: 'too many closer looks' });
        clearMark();
        stash();
        page.title.textContent = message.title;
        drawUnderline();
        if (message.thinking === true) showThinking();
        return reply(message, {});
      }
      case 'up': {
        if (stashed.length === 0) return reply(message, { ok: false, error: 'there is no board to go back up to' });
        unstash();
        return reply(message, { title: page.title.textContent });
      }
      case 'quiz':
        hideThinking();
        showQuiz(message);
        return reply(message, {});
      case 'sheet':
        if (message.on === true) return reply(message, { sheet: await layOutSheet() });
        removeSheet();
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
      marks: document.getElementById('marks'),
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
