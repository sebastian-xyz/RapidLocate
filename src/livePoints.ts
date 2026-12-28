// The photo pins while the time slider moves: a small WebGL layer drawn straight from the
// binary positions, one draw call for all of them. A GeoJSON source would send every point
// through MapLibre's worker on each frame, which takes far longer than a frame at 5,000
// photos.
import type { CustomLayerInterface, CustomRenderMethodInput, Map as MlMap } from 'maplibre-gl';

/** Colours by kind from `ipc.positions`: 1 low, 2 medium, 3 high, 4 already known. */
export type KindColors = Record<1 | 2 | 3 | 4, string>;

const VERTEX = `#version 300 es
uniform mat4 u_matrix;
uniform float u_size;
layout(location = 0) in vec2 a_pos;
layout(location = 1) in float a_kind;
flat out int v_kind;
void main() {
  gl_Position = u_matrix * vec4(a_pos, 0.0, 1.0);
  gl_PointSize = u_size;
  v_kind = int(a_kind);
}`;

const FRAGMENT = `#version 300 es
precision mediump float;
uniform vec3 u_colors[5];
flat in int v_kind;
out vec4 color;
void main() {
  float r = length(gl_PointCoord - 0.5) * 2.0;
  if (r > 1.0) discard;
  // No dark ring as on the resting pins: thousands of photos along a track would merge into
  // a band the colour of the map. Plain dots show as a coloured line on the track instead.
  color = vec4(u_colors[v_kind], 1.0 - smoothstep(0.8, 1.0, r));
}`;

/** Dot diameter in CSS pixels, as the filled part of the resting pins. */
const SIZE = 12;

/** Maximum latitude representable in Web Mercator (matching MapLibre). */
export const MAX_MERCATOR_LATITUDE = 85.0511287798066;

/** Maximum world copies rendered to either side of the viewport center copy. */
const MAX_WORLD_COPY_RADIUS = 3;

/**
 * Web Mercator x/y (0–1, as MapLibre's world coordinates) of `[lon, lat, kind]` triples,
 * relative to `origin` so that 32-bit floats stay exact to centimetres at any zoom.
 * Photos without a finite position are left out. Returns `[x, y, kind]` triples.
 */
export function packLivePoints(positions: Float64Array, origin: [number, number]): Float32Array {
  if (!Number.isFinite(origin[0]) || !Number.isFinite(origin[1])) return new Float32Array(0);
  const out = new Float32Array(positions.length);
  let n = 0;
  for (let i = 0; i + 2 < positions.length; i += 3) {
    const lon = positions[i]!;
    const lat = positions[i + 1]!;
    const kind = positions[i + 2]!;
    if (!Number.isFinite(lon) || !Number.isFinite(lat) || !Number.isFinite(kind)) continue;
    const [x, y] = mercator(lon, lat);
    const dx = x - origin[0];
    const dy = y - origin[1];
    if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(dx) || !Number.isFinite(dy)) continue;
    out[n++] = dx;
    out[n++] = dy;
    out[n++] = kind;
  }
  return out.subarray(0, n);
}

export function mercator(lon: number, lat: number): [number, number] {
  const clampedLat = Math.max(-MAX_MERCATOR_LATITUDE, Math.min(MAX_MERCATOR_LATITUDE, lat));
  const sin = Math.sin((clampedLat * Math.PI) / 180);
  const y = 0.5 - Math.log((1 + sin) / (1 - sin)) / (4 * Math.PI);
  return [(lon + 180) / 360, Math.max(0, Math.min(1, y))];
}

/**
 * Integer world-copy offsets covering `[west, east]` degrees of longitude,
 * clamped around the viewport center copy so extreme zoom-out stays bounded.
 */
export function worldCopiesForBounds(west: number, east: number): number[] {
  if (!Number.isFinite(west) || !Number.isFinite(east)) return [0];
  const lo = Math.min(west, east);
  const hi = Math.max(west, east);
  const centerCopy = Math.floor(((lo + hi) / 2 + 180) / 360);
  const minCopy = Math.max(centerCopy - MAX_WORLD_COPY_RADIUS, Math.floor((lo + 180) / 360));
  const maxCopy = Math.min(centerCopy + MAX_WORLD_COPY_RADIUS, Math.floor((hi + 180) / 360));
  const copies: number[] = [];
  for (let copy = minCopy; copy <= maxCopy; copy++) copies.push(copy);
  return copies;
}

/**
 * MapLibre's view-projection matrix works on world pixels (Mercator 0–1 times the world
 * size). Returns `m · S(scale) · T(x, y)` for points given relative to (x, y) in Mercator
 * units, computed in 64-bit and handed to the GPU as 32-bit.
 */
export function worldMatrix(m: ArrayLike<number>, scale: number, x: number, y: number): Float32Array {
  const out = Float32Array.from(m as ArrayLike<number>);
  for (let row = 0; row < 4; row++) {
    out[row] = m[row]! * scale;
    out[4 + row] = m[4 + row]! * scale;
    out[12 + row] = (m[row]! * x + m[4 + row]! * y) * scale + m[12 + row]!;
  }
  return out;
}

/** World size in pixels at `zoom`, as MapLibre counts it (512-pixel tiles). */
const worldSize = (zoom: number) => 512 * 2 ** zoom;

export class LivePointsLayer implements CustomLayerInterface {
  readonly type = 'custom';
  readonly renderingMode = '2d';
  private map: MlMap | null = null;
  private program: WebGLProgram | null = null;
  private vao: WebGLVertexArrayObject | null = null;
  private buffer: WebGLBuffer | null = null;
  private points: Float32Array = new Float32Array(0);
  private origin: [number, number] = [0, 0];
  private uploaded = true;
  private readonly colors: Float32Array;

  constructor(
    readonly id: string,
    colors: KindColors,
  ) {
    this.colors = new Float32Array(15);
    for (const kind of [1, 2, 3, 4] as const) this.colors.set(rgb(colors[kind]), kind * 3);
  }

  /** New positions from the slider; drawn with the next frame. */
  setPositions(positions: Float64Array) {
    let origin: [number, number] = [0, 0];
    for (let i = 0; i + 2 < positions.length; i += 3) {
      const lon = positions[i]!;
      const lat = positions[i + 1]!;
      const kind = positions[i + 2]!;
      if (!Number.isFinite(lon) || !Number.isFinite(lat) || !Number.isFinite(kind)) continue;
      const projected = mercator(lon, lat);
      if (Number.isFinite(projected[0]) && Number.isFinite(projected[1])) {
        origin = projected;
        break;
      }
    }
    this.origin = origin;
    this.points = packLivePoints(positions, this.origin);
    this.uploaded = false;
    this.map?.triggerRepaint();
  }

  onAdd(map: MlMap, gl: WebGL2RenderingContext) {
    this.map = map;
    this.program = link(gl);
    this.buffer = gl.createBuffer();
    this.vao = gl.createVertexArray();
    gl.bindVertexArray(this.vao);
    gl.bindBuffer(gl.ARRAY_BUFFER, this.buffer);
    gl.enableVertexAttribArray(0);
    gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 12, 0);
    gl.enableVertexAttribArray(1);
    gl.vertexAttribPointer(1, 1, gl.FLOAT, false, 12, 8);
    gl.bindVertexArray(null);
    // Ensure existing points are uploaded to the freshly created GPU buffer after context restoration.
    this.uploaded = false;
  }

  render(gl: WebGL2RenderingContext, options: CustomRenderMethodInput) {
    const count = this.points.length / 3;
    if (!this.program || count === 0) return;
    gl.useProgram(this.program);
    gl.bindVertexArray(this.vao);
    if (!this.uploaded) {
      gl.bindBuffer(gl.ARRAY_BUFFER, this.buffer);
      gl.bufferData(gl.ARRAY_BUFFER, this.points, gl.DYNAMIC_DRAW);
      this.uploaded = true;
    }
    const zoom = this.map?.getZoom() ?? 0;
    const scale = worldSize(zoom);
    const bounds = this.map?.getBounds?.();
    const copies =
      bounds && this.map?.getRenderWorldCopies?.() !== false
        ? worldCopiesForBounds(bounds.getWest(), bounds.getEast())
        : [0];
    const dpr = typeof globalThis.devicePixelRatio === 'number' ? globalThis.devicePixelRatio : 1;
    const matrixLocation = gl.getUniformLocation(this.program, 'u_matrix');
    gl.uniform1f(gl.getUniformLocation(this.program, 'u_size'), SIZE * dpr);
    gl.uniform3fv(gl.getUniformLocation(this.program, 'u_colors'), this.colors);
    gl.enable(gl.BLEND);
    // Straight-alpha output composited onto MapLibre's premultiplied-alpha framebuffer.
    gl.blendFuncSeparate(gl.SRC_ALPHA, gl.ONE_MINUS_SRC_ALPHA, gl.ONE, gl.ONE_MINUS_SRC_ALPHA);
    for (const copy of copies) {
      const matrix = worldMatrix(options.modelViewProjectionMatrix, scale, this.origin[0] + copy, this.origin[1]);
      gl.uniformMatrix4fv(matrixLocation, false, matrix);
      gl.drawArrays(gl.POINTS, 0, count);
    }
    gl.bindVertexArray(null);
  }

  onRemove(_map: MlMap, gl: WebGL2RenderingContext) {
    gl.deleteBuffer(this.buffer);
    gl.deleteVertexArray(this.vao);
    gl.deleteProgram(this.program);
    this.buffer = null;
    this.vao = null;
    this.program = null;
    this.map = null;
  }
}

function link(gl: WebGL2RenderingContext): WebGLProgram {
  const program = gl.createProgram();
  for (const [type, source] of [
    [gl.VERTEX_SHADER, VERTEX],
    [gl.FRAGMENT_SHADER, FRAGMENT],
  ] as const) {
    const shader = gl.createShader(type)!;
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) throw new Error(gl.getShaderInfoLog(shader) ?? 'shader');
    gl.attachShader(program, shader);
  }
  gl.linkProgram(program);
  if (!gl.getProgramParameter(program, gl.LINK_STATUS)) throw new Error(gl.getProgramInfoLog(program) ?? 'program');
  return program;
}

/** `#rrggbb` as 0–1 floats. */
function rgb(hex: string): [number, number, number] {
  const n = Number.parseInt(hex.slice(1), 16);
  return [(n >> 16) / 255, ((n >> 8) & 255) / 255, (n & 255) / 255];
}
