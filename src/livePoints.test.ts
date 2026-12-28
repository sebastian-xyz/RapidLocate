import type { CustomRenderMethodInput, Map as MlMap } from 'maplibre-gl';
import { describe, expect, it, vi } from 'vitest';

import { LivePointsLayer, MAX_MERCATOR_LATITUDE, mercator, packLivePoints, worldCopiesForBounds } from './livePoints';

const COLORS = {
  1: '#ef4444',
  2: '#f59e0b',
  3: '#22c55e',
  4: '#e8e8ec',
} as const;

const IDENTITY_MATRIX = [1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1];

function createMockGl() {
  const uploadedMatrices: Float32Array[] = [];
  const uploadedBuffers: Float32Array[] = [];
  const gl = {
    VERTEX_SHADER: 0x8b31,
    FRAGMENT_SHADER: 0x8b30,
    COMPILE_STATUS: 0x8b81,
    LINK_STATUS: 0x8b82,
    ARRAY_BUFFER: 0x8892,
    FLOAT: 0x1406,
    DYNAMIC_DRAW: 0x88e8,
    BLEND: 0x0be2,
    SRC_ALPHA: 0x0302,
    ONE_MINUS_SRC_ALPHA: 0x0303,
    ONE: 1,
    POINTS: 0,
    createProgram: vi.fn(() => ({ tag: 'program' })),
    createShader: vi.fn((type: number) => ({ tag: 'shader', type })),
    shaderSource: vi.fn(),
    compileShader: vi.fn(),
    getShaderParameter: vi.fn(() => true),
    getShaderInfoLog: vi.fn(() => ''),
    attachShader: vi.fn(),
    linkProgram: vi.fn(),
    getProgramParameter: vi.fn(() => true),
    getProgramInfoLog: vi.fn(() => ''),
    createBuffer: vi.fn(() => ({ tag: 'buffer' })),
    createVertexArray: vi.fn(() => ({ tag: 'vao' })),
    bindVertexArray: vi.fn(),
    bindBuffer: vi.fn(),
    enableVertexAttribArray: vi.fn(),
    vertexAttribPointer: vi.fn(),
    useProgram: vi.fn(),
    bufferData: vi.fn((_target: number, data: Float32Array) => {
      uploadedBuffers.push(new Float32Array(data));
    }),
    getUniformLocation: vi.fn((_program: unknown, name: string) => ({ name })),
    uniformMatrix4fv: vi.fn((_location: unknown, _transpose: boolean, value: Float32Array) => {
      uploadedMatrices.push(new Float32Array(value));
    }),
    uniform1f: vi.fn(),
    uniform3fv: vi.fn(),
    enable: vi.fn(),
    blendFunc: vi.fn(),
    blendFuncSeparate: vi.fn(),
    drawArrays: vi.fn(),
    deleteBuffer: vi.fn(),
    deleteVertexArray: vi.fn(),
    deleteProgram: vi.fn(),
  };
  return { gl: gl as unknown as WebGL2RenderingContext, mocks: gl, uploadedMatrices, uploadedBuffers };
}

function createMockMap(bounds: { west: number; east: number } = { west: -10, east: 20 }, zoom = 0) {
  return {
    getZoom: vi.fn(() => zoom),
    getBounds: vi.fn(() => ({
      getWest: () => bounds.west,
      getEast: () => bounds.east,
    })),
    getRenderWorldCopies: vi.fn(() => true),
    triggerRepaint: vi.fn(),
  } as unknown as MlMap;
}

const renderInput = (): CustomRenderMethodInput =>
  ({ modelViewProjectionMatrix: IDENTITY_MATRIX }) as unknown as CustomRenderMethodInput;

describe('polar coordinates and non-finite guards', () => {
  it('clamps polar latitudes ±90° to Web Mercator limits without Infinity or NaN', () => {
    const [nx, ny] = mercator(0, 90);
    const [sx, sy] = mercator(0, -90);
    expect(nx).toBe(0.5);
    expect(sx).toBe(0.5);
    expect(ny).toBe(0);
    expect(sy).toBe(1);
    expect(mercator(10, MAX_MERCATOR_LATITUDE)[1]).toBe(0);
    expect(mercator(10, -MAX_MERCATOR_LATITUDE)[1]).toBe(1);
    expect(Number.isFinite(mercator(10, 89.999)[1])).toBe(true);
    expect(Number.isFinite(mercator(10, -89.999)[1])).toBe(true);
  });

  it('does not poison origin or vertex buffer when the first point is at ±90°', () => {
    const layer = new LivePointsLayer('live-points', COLORS);
    const { gl, uploadedBuffers, uploadedMatrices } = createMockGl();
    const map = createMockMap();
    layer.onAdd(map, gl);
    layer.setPositions(new Float64Array([0, 90, 3, -9.14, 38.714, 2, 12, -90, 1]));
    layer.render(gl, renderInput());

    expect(uploadedBuffers).toHaveLength(1);
    expect(uploadedBuffers[0]!.length).toBe(9);
    expect(Array.from(uploadedBuffers[0]!).every((v) => Number.isFinite(v))).toBe(true);
    expect(uploadedMatrices).toHaveLength(1);
    expect(Array.from(uploadedMatrices[0]!).every((v) => Number.isFinite(v))).toBe(true);
  });

  it('handles non-first polar points and skips non-finite coordinates cleanly', () => {
    const origin = mercator(-9.14, 38.714);
    const packed = packLivePoints(
      new Float64Array([-9.14, 38.714, 2, 0, -90, 3, Infinity, 10, 1, 10, -Infinity, 1, NaN, 20, 1, 10, 20, NaN]),
      origin,
    );
    expect(packed.length).toBe(6);
    expect(Array.from(packed).every((v) => Number.isFinite(v))).toBe(true);
    expect(packLivePoints(new Float64Array([0, 0, 1]), [NaN, 0]).length).toBe(0);

    // Non-finite first point must not become the layer origin.
    const layer = new LivePointsLayer('live-points', COLORS);
    const { gl, uploadedBuffers, uploadedMatrices } = createMockGl();
    layer.onAdd(createMockMap(), gl);
    layer.setPositions(new Float64Array([Infinity, 10, 1, 0, NaN, 2, -9.14, 38.714, 3]));
    layer.render(gl, renderInput());
    expect(uploadedBuffers[0]!.length).toBe(3);
    expect(Array.from(uploadedBuffers[0]!)).toEqual([0, 0, 3]);
    expect(Array.from(uploadedMatrices[0]!).every((v) => Number.isFinite(v))).toBe(true);
  });
});

describe('antimeridian world copies', () => {
  it('computes visible world copy offsets across ±180° and bounds extreme zoom-out', () => {
    expect(worldCopiesForBounds(-10, 20)).toEqual([0]);
    expect(worldCopiesForBounds(180.5, 181.5)).toEqual([1]);
    expect(worldCopiesForBounds(171, 191)).toEqual([0, 1]);
    expect(worldCopiesForBounds(-190, -170)).toEqual([-1, 0]);
    expect(worldCopiesForBounds(530, 550)).toEqual([1, 2]);
    expect(worldCopiesForBounds(-5000, 5000)).toEqual([-3, -2, -1, 0, 1, 2, 3]);
    expect(worldCopiesForBounds(NaN, 10)).toEqual([0]);
  });

  it('renders every visible world copy across the antimeridian with shifted origin matrices', () => {
    const layer = new LivePointsLayer('live-points', COLORS);
    const { gl, mocks, uploadedMatrices } = createMockGl();
    const map = createMockMap({ west: 171, east: 191 }, 0);
    layer.onAdd(map, gl);
    layer.setPositions(new Float64Array([179, 0, 3, -179, 0, 2]));
    layer.render(gl, renderInput());

    expect(mocks.drawArrays).toHaveBeenCalledTimes(2);
    expect(uploadedMatrices).toHaveLength(2);
    const [originX] = mercator(179, 0);
    // Copy 0 places origin at originX * 512; copy 1 shifts by +1 world (512 px).
    expect(uploadedMatrices[0]![12]).toBeCloseTo(originX * 512, 3);
    expect(uploadedMatrices[1]![12]).toBeCloseTo((originX + 1) * 512, 3);
  });
});

describe('WebGL lifecycle and alpha blending', () => {
  it('resets uploaded state in onAdd so points re-upload after context loss / restoration', () => {
    const layer = new LivePointsLayer('live-points', COLORS);
    const first = createMockGl();
    const map = createMockMap();

    layer.onAdd(map, first.gl);
    layer.setPositions(new Float64Array([10, 50, 3]));
    layer.render(first.gl, renderInput());
    layer.render(first.gl, renderInput());
    expect(first.mocks.bufferData).toHaveBeenCalledTimes(1);

    // Simulate context loss cleanup followed by re-addition on a fresh WebGL2 context.
    layer.onRemove(map, first.gl);
    expect(first.mocks.deleteBuffer).toHaveBeenCalledTimes(1);
    expect(first.mocks.deleteVertexArray).toHaveBeenCalledTimes(1);
    expect(first.mocks.deleteProgram).toHaveBeenCalledTimes(1);

    const restored = createMockGl();
    layer.onAdd(map, restored.gl);
    layer.render(restored.gl, renderInput());
    expect(restored.mocks.bufferData).toHaveBeenCalledTimes(1);
    expect(restored.mocks.drawArrays).toHaveBeenCalledTimes(1);
  });

  it('uses blendFuncSeparate matching MapLibre straight-alpha blending contract', () => {
    const layer = new LivePointsLayer('live-points', COLORS);
    const { gl, mocks } = createMockGl();
    layer.onAdd(createMockMap(), gl);
    layer.setPositions(new Float64Array([10, 50, 3]));
    layer.render(gl, renderInput());

    expect(mocks.blendFunc).not.toHaveBeenCalled();
    expect(mocks.blendFuncSeparate).toHaveBeenCalledWith(
      gl.SRC_ALPHA,
      gl.ONE_MINUS_SRC_ALPHA,
      gl.ONE,
      gl.ONE_MINUS_SRC_ALPHA,
    );
  });
});
