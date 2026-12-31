// SPDX-License-Identifier: MIT
// The interfaces of the SVG elements that Vellium draws, with the values that
// scripts read of them. What it does not draw (animations, lighting and noise
// in filters, foreignObject) has none, so that a page can tell.

import {
  byId, defineSVGInterface, nativeRead, reflect, SVGElement, SVGGraphicsElement, svgSource, SVGSVGElement, svgValue,
} from "./document.js";
import type { Element } from "./document.js";
import { DOMException } from "./events.js";
import { DOMMatrix, DOMPoint, DOMRect } from "./geometry.js";
import type { Rect } from "./geometry.js";
import { constants } from "./interfaces.js";
import {
  svgAngle, svgAspectRatio, svgFree, svgKeyword, svgLength, svgLengths, svgNumber, svgNumbers, svgPoints, svgRect, svgString, svgTransforms,
} from "./svg.js";
import type { Keywords, SVGAngle, SVGLength, SVGNumber, SVGSource, SVGTransform } from "./svg.js";

const XLINK = "http://www.w3.org/1999/xlink";

type Members = Readonly<Record<string, (source: SVGSource, element: never) => object>>;
/** Gives an interface members that are the same object each time. */
function values(type: Function, members: Members): void {
  for (const [name, make] of Object.entries(members)) {
    const { get } = Object.getOwnPropertyDescriptor({ get [name]() { return svgValue(this as unknown as SVGElement, name, make); } }, name)!;
    Object.defineProperty(type.prototype, name, { configurable: true, enumerable: true, get });
  }
}
const length = (name: string, fallback = "0") => (source: SVGSource) => svgLength(source, name, fallback);
const string = (name: string) => (source: SVGSource) => svgString(source, name);
const number = (name: string, fallback = 0, place?: number) => (source: SVGSource) => svgNumber(source, name, fallback, place);
const keyword = (name: string, keywords: Keywords, fallback: number) => (source: SVGSource) => svgKeyword(source, name, keywords, fallback);
const place: Members = { x: length("x"), y: length("y") };
const box: Members = { ...place, width: length("width"), height: length("height") };
const viewBox: Members = { viewBox: svgRect, preserveAspectRatio: svgAspectRatio };
const units: Keywords = { userSpaceOnUse: 1, objectBoundingBox: 2 };

/** The `href` of an element, or its older `xlink:href`. */
const href: Members = {
  href: source => svgString({ ...source, attribute: name => source.attribute(name) ?? source.attribute(name, XLINK) }, "href"),
};

values(SVGSVGElement, { ...place, width: length("width", "100%"), height: length("height", "100%"), ...viewBox });
Object.defineProperties(SVGSVGElement.prototype, Object.getOwnPropertyDescriptors({
  createSVGNumber(): SVGNumber { return svgFree.number(); },
  createSVGLength(this: SVGSVGElement): SVGLength { return svgFree.length(svgSource(this)); },
  createSVGAngle(): SVGAngle { return svgFree.angle(); },
  createSVGPoint(): DOMPoint { return svgFree.point(); },
  createSVGMatrix(): DOMMatrix { return new DOMMatrix(); },
  createSVGRect(): DOMRect { return new DOMRect(); },
  createSVGTransform(): SVGTransform { return svgFree.transform(); },
  createSVGTransformFromMatrix(matrix: DOMMatrix): SVGTransform { return svgFree.transform(matrix); },
  getElementById(this: SVGSVGElement, id: string): Element | null { return byId(this, String(id)); },
}));

export class SVGGElement extends SVGGraphicsElement {}
defineSVGInterface(SVGGElement, "g");
export class SVGDefsElement extends SVGGraphicsElement {}
defineSVGInterface(SVGDefsElement, "defs");
export class SVGSwitchElement extends SVGGraphicsElement {}
defineSVGInterface(SVGSwitchElement, "switch");
export class SVGSymbolElement extends SVGGraphicsElement {}
values(SVGSymbolElement, viewBox);
defineSVGInterface(SVGSymbolElement, "symbol");
export class SVGUseElement extends SVGGraphicsElement {}
values(SVGUseElement, { ...box, ...href });
defineSVGInterface(SVGUseElement, "use");
export class SVGImageElement extends SVGGraphicsElement {}
values(SVGImageElement, { ...box, preserveAspectRatio: svgAspectRatio, ...href });
defineSVGInterface(SVGImageElement, "image");
export class SVGAElement extends SVGGraphicsElement {}
values(SVGAElement, { target: string("target"), ...href });
reflect(SVGAElement.prototype, { download: "download", rel: "rel", hreflang: "hreflang", type: "type" });
defineSVGInterface(SVGAElement, "a");
export class SVGTitleElement extends SVGElement {}
defineSVGInterface(SVGTitleElement, "title");
export class SVGDescElement extends SVGElement {}
defineSVGInterface(SVGDescElement, "desc");
export class SVGMetadataElement extends SVGElement {}
defineSVGInterface(SVGMetadataElement, "metadata");

type PointInit = { x?: number; y?: number };

export class SVGGeometryElement extends SVGGraphicsElement {
  getTotalLength(): number { return nativeRead(this, 28) as number; }
  getPointAtLength(distance: number): DOMPoint {
    const { x, y } = nativeRead(this, 29, Number(distance)) as Rect;
    return svgFree.point(x, y);
  }
  isPointInFill(point: PointInit = {}): boolean { return covers(this, point, "fill"); }
  isPointInStroke(point: PointInit = {}): boolean { return covers(this, point, "stroke"); }
}
function covers(shape: SVGGeometryElement, { x = 0, y = 0 }: PointInit, part: "fill" | "stroke"): boolean {
  [x, y] = [Number(x), Number(y)];
  return Number.isFinite(x) && Number.isFinite(y) && nativeRead(shape, part === "fill" ? 31 : 32, { x, y }) as boolean;
}
values(SVGGeometryElement, { pathLength: number("pathLength") });
defineSVGInterface(SVGGeometryElement);
export class SVGPathElement extends SVGGeometryElement {}
defineSVGInterface(SVGPathElement, "path");
export class SVGRectElement extends SVGGeometryElement {}
values(SVGRectElement, { ...box, rx: length("rx"), ry: length("ry") });
defineSVGInterface(SVGRectElement, "rect");
export class SVGCircleElement extends SVGGeometryElement {}
values(SVGCircleElement, { cx: length("cx"), cy: length("cy"), r: length("r") });
defineSVGInterface(SVGCircleElement, "circle");
export class SVGEllipseElement extends SVGGeometryElement {}
values(SVGEllipseElement, { cx: length("cx"), cy: length("cy"), rx: length("rx"), ry: length("ry") });
defineSVGInterface(SVGEllipseElement, "ellipse");
export class SVGLineElement extends SVGGeometryElement {}
values(SVGLineElement, { x1: length("x1"), y1: length("y1"), x2: length("x2"), y2: length("y2") });
defineSVGInterface(SVGLineElement, "line");
export class SVGPolygonElement extends SVGGeometryElement {}
values(SVGPolygonElement, { points: svgPoints, animatedPoints: svgPoints });
defineSVGInterface(SVGPolygonElement, "polygon");
export class SVGPolylineElement extends SVGGeometryElement {}
values(SVGPolylineElement, { points: svgPoints, animatedPoints: svgPoints });
defineSVGInterface(SVGPolylineElement, "polyline");

/** The numbers that the engine gives for each character of a text. */
const enum Character { StartX, StartY, EndX, EndY, X, Y, Width, Height, Rotation, Length, Ascent, Descent, Count }

function characters(text: SVGTextContentElement): number[] { return nativeRead(text, 30) as number[]; }
function character(text: SVGTextContentElement, index: number, method: string, given = "charnum"): (at: Character) => number {
  const all = characters(text), count = all.length / Character.Count;
  index = Number(index) >>> 0;
  if (index < count) return at => all[index * Character.Count + at];
  throw new DOMException(`Failed to execute '${method}' on 'SVGTextContentElement': The ${given} provided (${index}) is greater than or equal to the maximum bound (${count}).`, "IndexSizeError");
}

export class SVGTextContentElement extends SVGGraphicsElement {
  getComputedTextLength(): number { return nativeRead(this, 8) as number; }
  getNumberOfChars(): number { return characters(this).length / Character.Count; }
  getSubStringLength(start: number, count: number): number {
    character(this, start, "getSubStringLength");
    const all = characters(this);
    let length = 0;
    const from = Number(start) >>> 0, end = Math.min(from + (Number(count) >>> 0), all.length / Character.Count);
    for (let index = from; index < end; index++) length += all[index * Character.Count + Character.Length];
    return length;
  }
  getStartPositionOfChar(index: number): DOMPoint {
    const at = character(this, index, "getStartPositionOfChar");
    return svgFree.point(at(Character.StartX), at(Character.StartY));
  }
  getEndPositionOfChar(index: number): DOMPoint {
    const at = character(this, index, "getEndPositionOfChar");
    return svgFree.point(at(Character.EndX), at(Character.EndY));
  }
  getExtentOfChar(index: number): DOMRect {
    const at = character(this, index, "getExtentOfChar");
    return new DOMRect(at(Character.X), at(Character.Y), at(Character.Width), at(Character.Height));
  }
  getRotationOfChar(index: number): number { return character(this, index, "getRotationOfChar")(Character.Rotation); }
  getCharNumAtPosition({ x = 0, y = 0 }: PointInit = {}): number {
    const all = characters(this);
    for (let from = 0; from < all.length; from += Character.Count) {
      // The point as the character sees it, whose baseline starts at zero.
      const angle = -all[from + Character.Rotation] * Math.PI / 180;
      const left = Number(x) - all[from + Character.StartX], down = Number(y) - all[from + Character.StartY];
      const along = left * Math.cos(angle) - down * Math.sin(angle), below = left * Math.sin(angle) + down * Math.cos(angle);
      const length = Math.hypot(all[from + Character.EndX] - all[from + Character.StartX], all[from + Character.EndY] - all[from + Character.StartY]);
      if (along >= 0 && along <= length && below >= -all[from + Character.Ascent] && below <= all[from + Character.Descent]) return from / Character.Count;
    }
    return -1;
  }
}
values(SVGTextContentElement, {
  // A text without one is as long as it comes out.
  textLength: (source, text: SVGTextContentElement) =>
    svgLength({ ...source, attribute: name => source.attribute(name) ?? String(text.getComputedTextLength()) }, "textLength", "0"),
  lengthAdjust: keyword("lengthAdjust", { spacing: 1, spacingAndGlyphs: 2 }, 1),
});
constants(SVGTextContentElement, { LENGTHADJUST_UNKNOWN: 0, LENGTHADJUST_SPACING: 1, LENGTHADJUST_SPACINGANDGLYPHS: 2 });
defineSVGInterface(SVGTextContentElement);
export class SVGTextPositioningElement extends SVGTextContentElement {}
values(SVGTextPositioningElement, {
  x: source => svgLengths(source, "x"), y: source => svgLengths(source, "y"), dx: source => svgLengths(source, "dx"), dy: source => svgLengths(source, "dy"),
  rotate: source => svgNumbers(source, "rotate"),
});
defineSVGInterface(SVGTextPositioningElement);
export class SVGTextElement extends SVGTextPositioningElement {}
defineSVGInterface(SVGTextElement, "text");
export class SVGTSpanElement extends SVGTextPositioningElement {}
defineSVGInterface(SVGTSpanElement, "tspan");
export class SVGTextPathElement extends SVGTextContentElement {}
values(SVGTextPathElement, {
  startOffset: length("startOffset"), method: keyword("method", { align: 1, stretch: 2 }, 1), spacing: keyword("spacing", { auto: 1, exact: 2 }, 2), ...href,
});
constants(SVGTextPathElement, {
  TEXTPATH_METHODTYPE_UNKNOWN: 0, TEXTPATH_METHODTYPE_ALIGN: 1, TEXTPATH_METHODTYPE_STRETCH: 2,
  TEXTPATH_SPACINGTYPE_UNKNOWN: 0, TEXTPATH_SPACINGTYPE_AUTO: 1, TEXTPATH_SPACINGTYPE_EXACT: 2,
});
defineSVGInterface(SVGTextPathElement, "textPath");

export class SVGMarkerElement extends SVGElement {
  setOrientToAuto(): void { this.setAttribute("orient", "auto"); }
  setOrientToAngle(angle: SVGAngle): void { this.setAttribute("orient", angle.valueAsString); }
}
values(SVGMarkerElement, {
  refX: length("refX"), refY: length("refY"), markerWidth: length("markerWidth", "3"), markerHeight: length("markerHeight", "3"),
  markerUnits: keyword("markerUnits", { userSpaceOnUse: 1, strokeWidth: 2 }, 2), ...viewBox,
  orientAngle: svgAngle,
  orientType: source => svgKeyword({
    ...source,
    write: (name, value) => source.write(name, value === "angle" ? "0" : value),
    attribute: name => {
      const text = source.attribute(name) ?? "";
      return text.startsWith("auto") ? text : "angle";
    },
  }, "orient", { auto: 1, angle: 2 }, 0),
});
constants(SVGMarkerElement, {
  SVG_MARKERUNITS_UNKNOWN: 0, SVG_MARKERUNITS_USERSPACEONUSE: 1, SVG_MARKERUNITS_STROKEWIDTH: 2,
  SVG_MARKER_ORIENT_UNKNOWN: 0, SVG_MARKER_ORIENT_AUTO: 1, SVG_MARKER_ORIENT_ANGLE: 2,
});
defineSVGInterface(SVGMarkerElement, "marker");
export class SVGPatternElement extends SVGElement {}
values(SVGPatternElement, {
  patternUnits: keyword("patternUnits", units, 2), patternContentUnits: keyword("patternContentUnits", units, 1),
  patternTransform: source => svgTransforms(source, "patternTransform"), ...box, ...viewBox, ...href,
});
defineSVGInterface(SVGPatternElement, "pattern");
const around: Members = { x: length("x", "-10%"), y: length("y", "-10%"), width: length("width", "120%"), height: length("height", "120%") };
export class SVGMaskElement extends SVGElement {}
values(SVGMaskElement, { maskUnits: keyword("maskUnits", units, 2), maskContentUnits: keyword("maskContentUnits", units, 1), ...around });
defineSVGInterface(SVGMaskElement, "mask");
export class SVGClipPathElement extends SVGElement {}
values(SVGClipPathElement, { clipPathUnits: keyword("clipPathUnits", units, 1), transform: source => svgTransforms(source) });
defineSVGInterface(SVGClipPathElement, "clipPath");

export class SVGGradientElement extends SVGElement {}
values(SVGGradientElement, {
  gradientUnits: keyword("gradientUnits", units, 2), gradientTransform: source => svgTransforms(source, "gradientTransform"),
  spreadMethod: keyword("spreadMethod", { pad: 1, reflect: 2, repeat: 3 }, 1), ...href,
});
constants(SVGGradientElement, { SVG_SPREADMETHOD_UNKNOWN: 0, SVG_SPREADMETHOD_PAD: 1, SVG_SPREADMETHOD_REFLECT: 2, SVG_SPREADMETHOD_REPEAT: 3 });
defineSVGInterface(SVGGradientElement);
export class SVGLinearGradientElement extends SVGGradientElement {}
values(SVGLinearGradientElement, { x1: length("x1", "0%"), y1: length("y1", "0%"), x2: length("x2", "100%"), y2: length("y2", "0%") });
defineSVGInterface(SVGLinearGradientElement, "linearGradient");
export class SVGRadialGradientElement extends SVGGradientElement {}
values(SVGRadialGradientElement, {
  cx: length("cx", "50%"), cy: length("cy", "50%"), r: length("r", "50%"), fx: length("fx", "50%"), fy: length("fy", "50%"), fr: length("fr", "0%"),
});
defineSVGInterface(SVGRadialGradientElement, "radialGradient");
export class SVGStopElement extends SVGElement {}
values(SVGStopElement, { offset: number("offset") });
defineSVGInterface(SVGStopElement, "stop");

export class SVGFilterElement extends SVGElement {}
values(SVGFilterElement, { filterUnits: keyword("filterUnits", units, 2), primitiveUnits: keyword("primitiveUnits", units, 1), ...around, ...href });
defineSVGInterface(SVGFilterElement, "filter");

/** What each step of a filter has: the part of the picture it is for and the name of what comes out. */
const step: Members = { x: length("x", "0%"), y: length("y", "0%"), width: length("width", "100%"), height: length("height", "100%"), result: string("result") };
const input: Members = { in1: string("in") };
const deviation: Members = { stdDeviationX: number("stdDeviation", 0, 0), stdDeviationY: number("stdDeviation", 0, 1) };
function setStdDeviation(this: SVGElement, x: number, y: number): void { this.setAttribute("stdDeviation", `${Number(x)} ${Number(y)}`); }

/** Keywords in the order of their numbers, which start at one. */
const numbered = (text: string): Keywords => Object.fromEntries(text.split(" ").map((name, index) => [name, index + 1]));
/** The constants of an interface for keywords. */
const named = (prefix: string, keywords: Keywords) => ({
  [`${prefix}UNKNOWN`]: 0, ...Object.fromEntries(Object.entries(keywords).map(([name, value]) => [prefix + name.toUpperCase().replace("-", "_"), value])),
});

export class SVGFEBlendElement extends SVGElement {}
const modes = numbered("normal multiply screen darken lighten overlay color-dodge color-burn hard-light soft-light difference exclusion hue saturation color luminosity");
values(SVGFEBlendElement, { ...input, in2: string("in2"), mode: keyword("mode", modes, 1), ...step });
constants(SVGFEBlendElement, named("SVG_FEBLEND_MODE_", modes));
defineSVGInterface(SVGFEBlendElement, "feBlend");
export class SVGFEColorMatrixElement extends SVGElement {}
const matrixTypes = numbered("matrix saturate hueRotate luminanceToAlpha");
values(SVGFEColorMatrixElement, { ...input, type: keyword("type", matrixTypes, 1), values: source => svgNumbers(source, "values"), ...step });
constants(SVGFEColorMatrixElement, named("SVG_FECOLORMATRIX_TYPE_", matrixTypes));
defineSVGInterface(SVGFEColorMatrixElement, "feColorMatrix");
export class SVGFEComponentTransferElement extends SVGElement {}
values(SVGFEComponentTransferElement, { ...input, ...step });
defineSVGInterface(SVGFEComponentTransferElement, "feComponentTransfer");
export class SVGComponentTransferFunctionElement extends SVGElement {}
const functionTypes = numbered("identity table discrete linear gamma");
values(SVGComponentTransferFunctionElement, {
  type: keyword("type", functionTypes, 1), tableValues: source => svgNumbers(source, "tableValues"), slope: number("slope", 1), intercept: number("intercept"),
  amplitude: number("amplitude", 1), exponent: number("exponent", 1), offset: number("offset"),
});
constants(SVGComponentTransferFunctionElement, named("SVG_FECOMPONENTTRANSFER_TYPE_", functionTypes));
defineSVGInterface(SVGComponentTransferFunctionElement);
export class SVGFEFuncRElement extends SVGComponentTransferFunctionElement {}
defineSVGInterface(SVGFEFuncRElement, "feFuncR");
export class SVGFEFuncGElement extends SVGComponentTransferFunctionElement {}
defineSVGInterface(SVGFEFuncGElement, "feFuncG");
export class SVGFEFuncBElement extends SVGComponentTransferFunctionElement {}
defineSVGInterface(SVGFEFuncBElement, "feFuncB");
export class SVGFEFuncAElement extends SVGComponentTransferFunctionElement {}
defineSVGInterface(SVGFEFuncAElement, "feFuncA");
export class SVGFECompositeElement extends SVGElement {}
const operators = numbered("over in out atop xor arithmetic");
values(SVGFECompositeElement, {
  ...input, in2: string("in2"), operator: keyword("operator", operators, 1), k1: number("k1"), k2: number("k2"), k3: number("k3"), k4: number("k4"), ...step,
});
constants(SVGFECompositeElement, named("SVG_FECOMPOSITE_OPERATOR_", operators));
defineSVGInterface(SVGFECompositeElement, "feComposite");
export class SVGFEDropShadowElement extends SVGElement {
  declare setStdDeviation: typeof setStdDeviation;
}
values(SVGFEDropShadowElement, {
  ...input, dx: number("dx", 2), dy: number("dy", 2), stdDeviationX: number("stdDeviation", 2, 0), stdDeviationY: number("stdDeviation", 2, 1), ...step,
});
defineSVGInterface(SVGFEDropShadowElement, "feDropShadow");
export class SVGFEFloodElement extends SVGElement {}
values(SVGFEFloodElement, step);
defineSVGInterface(SVGFEFloodElement, "feFlood");
export class SVGFEGaussianBlurElement extends SVGElement {
  declare setStdDeviation: typeof setStdDeviation;
}
values(SVGFEGaussianBlurElement, { ...input, ...deviation, ...step });
defineSVGInterface(SVGFEGaussianBlurElement, "feGaussianBlur");
for (const type of [SVGFEDropShadowElement, SVGFEGaussianBlurElement]) {
  Object.defineProperty(type.prototype, "setStdDeviation", { value: setStdDeviation, writable: true, enumerable: true, configurable: true });
}
export class SVGFEImageElement extends SVGElement {}
values(SVGFEImageElement, { preserveAspectRatio: svgAspectRatio, ...step, ...href });
defineSVGInterface(SVGFEImageElement, "feImage");
export class SVGFEMergeElement extends SVGElement {}
values(SVGFEMergeElement, step);
defineSVGInterface(SVGFEMergeElement, "feMerge");
export class SVGFEMergeNodeElement extends SVGElement {}
values(SVGFEMergeNodeElement, input);
defineSVGInterface(SVGFEMergeNodeElement, "feMergeNode");
export class SVGFEOffsetElement extends SVGElement {}
values(SVGFEOffsetElement, { ...input, dx: number("dx"), dy: number("dy"), ...step });
defineSVGInterface(SVGFEOffsetElement, "feOffset");
