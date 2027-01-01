'use strict';
const vertex = `#version 300 es
precision highp float;
layout(location=0) in vec3 position;
layout(location=1) in vec4 surface;
uniform vec2 angles;
uniform vec2 scale;
uniform float pixels;
uniform float level;
uniform int mode;
uniform bool cloud;
out vec3 normal;
out vec3 point;
out float ao;
out float scatter;

vec3 rotate(vec3 p) {
  vec2 c = cos(angles), s = sin(angles);
  p.xz = mat2(c.x, -s.x, s.x, c.x) * p.xz;
  p.yz = mat2(c.y, s.y, -s.y, c.y) * p.yz;
  return p;
}

void main() {
  normal = rotate(surface.xyz);
  ao = surface.w;
  point = rotate(position * (1.0 / 17300.0));
  scatter = 0.0;
  vec3 p = point;
  if (cloud) {
    // A small fraction of the samples spread out beyond the silhouette.
    uint seed = uint(gl_VertexID) * 747796405u + 2891336453u;
    vec3 rand = vec3(uvec3(seed,seed*1597334677u,seed*3812015801u) >> 16u)/65535.;
    float free = pow(rand.x, 9.);
    float spread = smoothstep(-0.1, 0.75, p.x) + smoothstep(0., .82, level-p.y);
    scatter = free * (0.19 + spread * .57);
    p.xy += vec2((rand.y-.26)*1.3,rand.z-.6) * scatter;
    p.z += 0.005 + .1 * scatter;
    gl_PointSize = pixels * (0.82 + rand.y*.87 + scatter*.9);
  }
  vec2 center = (mode == 0) ? vec2(0.,-.022) : vec2(0.,.035);
  gl_Position = vec4(p.xy * scale + center, -p.z*.37, 1.);
}`;

const fragment = `#version 300 es
precision highp float;
precision highp int;
in vec3 normal;
in vec3 point;
in float ao;
in float scatter;
uniform int mode;
uniform bool cloud;
uniform float level;
uniform float pixels;
out vec4 ink;

void main() {
  vec3 n = normalize(normal);
  if (!gl_FrontFacing && !cloud) {
    ink = vec4(.066,.042,.114,1.);
    return;
  }
  float key = max(0., dot(n, normalize(vec3(-.72, .65, .40))));
  float bounce = max(0., dot(n, normalize(vec3(.82, .38, -.32))));
  float rim = pow(1.-abs(n.z), 2.);
  float top = max(0., n.y);
  float light = (.105 + .73*key + .115*top + .09*rim) * ao;
  float delta = point.y-level;
  float beam = exp(-abs(delta)*16.);
  vec3 purple = vec3(.46,.18,1.);
  if (cloud) {
    float coverage = 1. - smoothstep(.26,.50,length(gl_PointCoord-.5));
    float value = (.32+.65*light+.25*bounce+.28*rim)*ao;
    vec3 color = mix(vec3(.35,.098,1.),vec3(.87,.77,1.),clamp(value+beam*.5-.27,0.,1.));
    float density = mode == 2 ? .90 : (1.-smoothstep(.0,.2,delta)) * smoothstep(-.95,-.54,point.y);
    float alpha = max(density*max(n.z+.28,.28), scatter*1.3);
    ink = vec4(color, coverage*clamp(alpha*value*1.95,.0,1.));
    return;
  }
  vec3 base = vec3(1.,.975,1.)*light + vec3(.105,.086,.149)*ao;
  base += (purple * .75 + vec3(.11)) * bounce * ao;
  if (mode == 1) {
    ink = vec4(base,1.);
    return;
  }
  if (mode == 2) {
    ink = vec4(vec3(.045,.034,.088)+purple*.12*light,1.);
    return;
  }
  if (mode == 3) {
    ink = vec4(purple*(.18+.28*light)+vec3(.035),1.);
    return;
  }
  if (mode == 4) {
    ink = vec4(vec3(.52,.4,.86)*(.6+light),1.);
    return;
  }
  if (delta < -.006) {
    ink=vec4(vec3(.032,.027,.055) + purple * (.07 + .18*light + .44*beam)*ao, smoothstep(-.95,-.60,point.y));
    return;
  }
  float grain = fract(52.982 * fract(dot(gl_FragCoord.xy,vec2(.06711,.005837))))-.5;
  base += purple * (beam * .72 + rim*.16) + vec3(.06*grain);
  base = mix(base,vec3(.96,.87,1.),exp(-abs(delta)*225.));
  ink = vec4(base,1.);
}`;

// One indexed surface supplies the solid, edges, and point samples.
function samples(vertices, faces, normals) {
  const count = faces.length;
  const xyz = new Int16Array(3 * count);
  const light = new Int8Array(4 * count);
  let seed = 125;
  function random() {
    seed = Math.imul(seed, 1664525) + 1013904223 >>> 0;
    return seed / 4294967296;
  }
  for (let i = 0; i < count; i++) {
    const j = i - i % 3;
    const a = faces[j], b = faces[j+1], c = faces[j+2];
    const x = Math.sqrt(random()), y = x * random();
    for (let k = 0; k < 3; k++) {
      xyz[3*i+k] = (1-x)*vertices[3*a+k] + (x-y)*vertices[3*b+k] + y*vertices[3*c+k];
    }
    for (let k = 0; k < 4; k++) {
      light[4*i+k] = (1-x)*normals[4*a+k] + (x-y)*normals[4*b+k] + y*normals[4*c+k];
    }
  }
  return [xyz, light];
}

function createRenderer(gl, data) {
  const [count, triangles] = new Uint32Array(data, 0, 2);
  const vertices = new Int16Array(data, 8, count * 3);
  const normals = new Int8Array(data, 8 + count * 6, count * 4);
  const faces = new Uint16Array(data, 8 + count * 10, triangles * 3);
  const program = gl.createProgram();
  for (const [type, source] of [[gl.VERTEX_SHADER, vertex], [gl.FRAGMENT_SHADER, fragment]]) {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw Error(gl.getShaderInfoLog(shader));
    gl.attachShader(program, shader);
    gl.deleteShader(shader);
  }
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw Error(gl.getProgramInfoLog(program));
  gl.useProgram(program);
  function buffer(target, source) {
    gl.bindBuffer(target, gl.createBuffer());
    gl.bufferData(target, source, gl.STATIC_DRAW);
  }
  function geometry(position, shading, indices) {
    const id = gl.createVertexArray();
    gl.bindVertexArray(id);
    buffer(gl.ARRAY_BUFFER, position);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 3, gl.SHORT, false, 0, 0);
    buffer(gl.ARRAY_BUFFER, shading);
    gl.enableVertexAttribArray(1);
    gl.vertexAttribPointer(1, 4, gl.BYTE, true, 0, 0);
    if (indices) buffer(gl.ELEMENT_ARRAY_BUFFER, indices);
    return id;
  }
  const surface = geometry(vertices, normals, faces);
  const cloud = geometry(...samples(vertices, faces, normals));
  let edges;
  function wireframe() {
    const pairs = new Uint16Array(faces.length * 2);
    for (let i = 0; i < faces.length; i++) {
      pairs[2*i] = faces[i];
      pairs[2*i+1] = faces[i%3===2 ? i-2 : i+1];
    }
    return geometry(vertices, normals, pairs);
  }
  const location = name => gl.getUniformLocation(program, name);
  const angle = location('angles'), scale = location('scale'), pixels = location('pixels');
  const mode = location('mode'), dots = location('cloud'), level = location('level');
  gl.enable(gl.DEPTH_TEST);
  gl.blendFuncSeparate(gl.SRC_ALPHA,gl.ONE_MINUS_SRC_ALPHA,gl.ONE,gl.ONE_MINUS_SRC_ALPHA);

  return function render(yaw, pitch, view, cut) {
    const w = gl.drawingBufferWidth, h = gl.drawingBufferHeight;
    gl.viewport(0,0,w,h);
    gl.clear(gl.COLOR_BUFFER_BIT | gl.DEPTH_BUFFER_BIT);
    gl.uniform2f(angle, yaw, pitch);
    const size = view === 0 ? Math.min(w * .86, h * .945) : Math.min(w * .69, h * .79);
    gl.uniform2f(scale, size / w, size / h);
    gl.uniform1f(pixels, Math.max(1.,size/435));
    gl.uniform1f(level, cut);
    gl.uniform1i(mode, view);
    gl.uniform1i(dots, 0);
    gl.bindVertexArray(surface);
    gl.drawElements(gl.TRIANGLES, faces.length, gl.UNSIGNED_SHORT, 0);
    if (view === 3) {
      edges ??= wireframe();
      gl.bindVertexArray(edges);
      gl.uniform1i(mode,4);
      gl.depthFunc(gl.LEQUAL);
      gl.drawElements(gl.LINES, faces.length*2, gl.UNSIGNED_SHORT, 0);
      gl.depthFunc(gl.LESS);
    }
    if (view === 0 || view === 2) {
      gl.enable(gl.BLEND);
      gl.depthMask(false);
      gl.uniform1i(dots, 1);
      gl.bindVertexArray(cloud);
      gl.drawArrays(gl.POINTS, 0, faces.length);
      gl.depthMask(true);
      gl.disable(gl.BLEND);
    }
  };
}
async function setupViewer() {
  const viewer = document.querySelector('.viewer');
  const canvas = viewer.querySelector('canvas');
  const gl = canvas.getContext('webgl2', {alpha:true, antialias:true, premultipliedAlpha:false});
  if (!gl) return;
  const response = await fetch('media/portrait.bin');
  if (!response.ok) return;
  const data = await response.arrayBuffer();
  const original = {yaw:3.26, pitch:-.16};
  let render = createRenderer(gl, data);
  let {yaw, pitch} = original;
  let mode = 0;
  let frame = 0;
  const buttons = [...viewer.querySelectorAll('[data-view]')];
  function paint() {
    frame = 0;
    const dpr = Math.min(window.devicePixelRatio || 1, 2);
    const w = Math.round(canvas.clientWidth*dpr), h = Math.round(canvas.clientHeight*dpr);
    if (!render || w === 0 || h === 0) return;
    if (w !== canvas.width || h !== canvas.height) {
      canvas.width = w;
      canvas.height = h;
    }
    render(yaw, pitch, mode, -.182);
    viewer.classList.add('ready');
  }
  function schedule() {
    if (!frame) frame = requestAnimationFrame(paint);
  }
  function orbit(dx, dy) {
    yaw += dx;
    pitch = Math.max(-.46,Math.min(.42,pitch+dy));
    schedule();
  }
  let drag;
  canvas.addEventListener('pointerdown', event => {
    if (drag || event.button !== 0) return;
    drag = {id:event.pointerId, x:event.clientX, y:event.clientY};
    canvas.setPointerCapture(drag.id);
  });
  canvas.addEventListener('pointermove', event => {
    if (event.pointerId !== drag?.id) return;
    const dx = event.clientX - drag.x, dy = event.clientY - drag.y;
    orbit(dx * 6 / canvas.clientWidth, event.pointerType === 'touch' ? 0 : dy * 2 / canvas.clientHeight);
    drag.x = event.clientX;
    drag.y = event.clientY;
  });
  canvas.addEventListener('lostpointercapture', () => drag = null);
  function reset() {
    ({yaw,pitch} = original);
    schedule();
  }
  canvas.addEventListener('keydown', event => {
    const arrows = {ArrowLeft:[-.16,0], ArrowRight:[.16,0], ArrowUp:[0,-.09], ArrowDown:[0,.09]};
    if (event.key === 'Home') reset();
    else if (Object.hasOwn(arrows,event.key)) orbit(...arrows[event.key]);
    else return;
    event.preventDefault();
  });
  viewer.querySelector('.reset').addEventListener('click',reset);
  for (const button of buttons) {
    button.addEventListener('click', () => {
      for (const item of buttons) item.setAttribute('aria-pressed',String(item===button));
      mode = Number(button.dataset.view);
      viewer.dataset.mode = String(mode);
      schedule();
    });
  }
  canvas.addEventListener('webglcontextlost', event => {
    event.preventDefault();
    viewer.classList.remove('ready');
    canvas.tabIndex = -1;
    render = null;
  });
  canvas.addEventListener('webglcontextrestored', () => {
    render = createRenderer(gl, data);
    canvas.tabIndex = 0;
    schedule();
  });
  new ResizeObserver(schedule).observe(canvas);
  canvas.tabIndex = 0;
  paint();
}

setupViewer().catch(error => console.warn('Showing the static model instead.', error));
