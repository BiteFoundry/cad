import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";

import {
  BYOK_PROVIDERS,
  BYOK_TOOLS,
  REVIEW_PRESETS,
  detectByokProvider,
  formatDiffResult,
  formatSelectionContext,
  listByokModels,
  loadByokKey,
  parseInlineMarkdown,
  parseMarkdownBlocks,
  runByokAgent,
  saveByokKey,
  serializeRequestBody,
} from "./agent-byok.js";

const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR4nGNgYGBgAAAABQABh6FO1AAAAABJRU5ErkJggg==";
const ASK = [{ role: "user", text: "What is open?" }];

/**
 * A fetch that answers with `replies` in order, each `{ status?, body }` or a function of the call,
 * and keeps what it was sent as `{ url, method, headers, body }` with the body parsed at call time.
 */
function fakeFetch(replies) {
  const calls = [];
  const fetchImpl = async (url, init) => {
    init.signal?.throwIfAborted();
    calls.push({ url, method: init.method, headers: init.headers, body: JSON.parse(init.body) });
    let reply = replies[calls.length - 1];
    if (typeof reply === "function") reply = reply(init);
    assert.ok(reply, `unexpected request ${calls.length} to ${url}`);
    const text = typeof reply.body === "string" ? reply.body : JSON.stringify(reply.body);
    return new Response(text, { status: reply.status ?? 200 });
  };
  return { fetchImpl, calls };
}

/** Session storage as a Map, with the calls it took. */
function fakeStorage() {
  const items = new Map();
  const log = [];
  return {
    items,
    log,
    getItem: (key) => (log.push(`get ${key}`), items.get(key) ?? null),
    setItem: (key, value) => (log.push(`set ${key}`), void items.set(key, String(value))),
    removeItem: (key) => (log.push(`remove ${key}`), void items.delete(key)),
  };
}

/** Run the agent against `replies` and return what it resolved, the requests, the events and the tool calls. */
async function run(provider, replies, { tool = () => ({ json: { ok: true } }), ...options } = {}) {
  const { fetchImpl, calls } = fakeFetch(replies);
  const events = [];
  const toolCalls = [];
  const executeTool = async (name, args) => {
    toolCalls.push({ name, args });
    return tool(name, args);
  };
  const result = await runByokAgent({
    provider,
    apiKey: "sk-test",
    messages: ASK,
    executeTool,
    fetchImpl,
    onEvent: (event) => events.push(event),
    ...options,
  });
  return { result, calls, events, toolCalls };
}

const openaiCalls = (...calls) => ({
  body: {
    status: "completed",
    output: calls.map(([id, name, args], i) => ({
      id: `fc_${i}`,
      type: "function_call",
      call_id: id,
      name,
      arguments: typeof args === "string" ? args : JSON.stringify(args),
    })),
  },
});
const openaiText = (text) => ({
  body: {
    status: "completed",
    output: [{ id: "msg_0", type: "message", role: "assistant", content: [{ type: "output_text", text }] }],
  },
});
const chatCalls = (...calls) => ({
  body: {
    choices: [
      {
        finish_reason: "tool_calls",
        message: {
          role: "assistant",
          content: null,
          tool_calls: calls.map(([id, name, args]) => ({
            id,
            type: "function",
            function: { name, arguments: typeof args === "string" ? args : JSON.stringify(args) },
          })),
        },
      },
    ],
  },
});
const chatText = (content) => ({ body: { choices: [{ finish_reason: "stop", message: { role: "assistant", content } }] } });
/** The `op` tags of cad_edit: the 49 EditOp variants in snake_case. */
const EDIT_OPS = [
  "add_line", "add_polyline", "add_rect", "add_circle", "add_arc", "add_text",
  "move", "copy", "rotate", "scale", "mirror", "erase", "set_layer", "edit_text", "move_grip",
  "offset", "trim", "extend", "fillet", "chamfer", "stretch", "join", "break", "explode", "array_rect", "array_polar",
  "add_dim_linear", "add_dim_aligned", "add_dim_radius", "add_dim_diameter", "add_hatch",
  "set_properties", "upsert_layer", "delete_layer",
  "create_block", "insert_block", "edit_attributes", "add_dim_angular", "align", "purge", "audit",
  "add_layout", "copy_layout", "rename_layout", "delete_layout", "add_viewport", "edit_viewport", "set_viewport_layers", "add_revcloud",
];
const V20 = {
  number: ["scale_x", "scale_y", "width", "view_height", "twist_deg"],
  string: ["plot_style_sheet", "layout", "source", "old_name", "new_name"],
  boolean: ["scale_to_fit", "fix", "locked", "active", "clear_clip"],
  point: ["base_point", "pos", "vertex", "arc_point", "src1", "dst1", "src2", "dst2", "paper_mm", "view_center"],
  layers: ["freeze", "thaw", "frozen_layers"],
};
const EDIT_FIELDS_V17 = {
  number: ["distance", "radius", "dist1", "dist2", "tol", "col_spacing", "row_spacing", "total_angle_deg", "text_height", "scale"],
  string: ["target", "first", "second", "text_override", "pattern", "color", "lineweight", "linetype", "name"],
  boolean: ["rotate_items", "solid", "on", "frozen"],
  count: ["cols", "rows", "count"],
  point: ["side_point", "pick_point", "pick1", "pick2", "p1", "p2", "line_pos", "center", "chord_point"],
  handles: ["cutting_edges", "boundary_edges"],
};
const claude = (stop_reason, ...content) => ({ body: { role: "assistant", stop_reason, content } });
const gemini = (...parts) => ({ body: { candidates: [{ finishReason: "STOP", content: { role: "model", parts } }] } });

test("the providers and the sixteen tool schemas are the frozen contract", () => {
  assert.deepEqual(BYOK_PROVIDERS, {
    openai: { label: "OpenAI", defaultModel: "gpt-5.2" },
    anthropic: { label: "Anthropic", defaultModel: "claude-sonnet-5-6" },
    gemini: { label: "Gemini", defaultModel: "gemini-2.5-pro" },
    openrouter: { label: "OpenRouter", defaultModel: "openai/gpt-5.2" },
  });
  const file = { type: "string" };
  const fileOnly = { type: "object", properties: { file } };
  const number = { type: "number" };
  const layers = { type: "array", items: { type: "string" } };
  const unit = { type: "string", enum: ["mm", "cm", "m", "in", "ft"] };
  const tuple = (n, items = number) => ({ type: "array", minItems: n, maxItems: n, items });
  const string = { type: "string" };
  const bool = { type: "boolean" };
  const role = {
    type: "string", enum: [
      "column", "beam", "struct_wall", "slab", "foundation", "grid",
      "arch_wall", "arch_door", "arch_window", "room_boundary", "shaft", "elec_shaft", "elec_room",
      "escape_stair", "emergency_elevator", "combustible_storage", "floor_boundary", "hydrant_excluded",
      "fire_zone", "fire_wall", "fire_shutter", "fire_pipe", "fire_duct", "hydrant",
      "mech_duct", "mech_pipe", "wet_pipe", "gas_pipe", "gas_meter", "gas_joint", "riser",
      "elec_tray", "elec_conduit", "elec_panel", "elec_meter_switchgear", "elec_switch", "elec_outlet",
      "ev_charger", "insul", "ignore", "unclassified",
    ],
  };
  const overrides = {
    type: "array", items: { type: "object", required: ["layer", "role"], properties: { layer: string, role } },
  };
  assert.deepEqual(
    BYOK_TOOLS.map(({ name, parameters }) => [name, parameters]),
    [
      ["cad_viewer_state", { type: "object", properties: {}, additionalProperties: false }],
      ["cad_info", fileOnly],
      ["cad_takeoff", fileOnly],
      ["cad_lint", { type: "object", properties: { file, profile: { type: "string", enum: ["default", "aia", "iso13567", "ks", "compliance"] } } }],
      ["cad_script", { type: "object", required: ["script"], properties: { file, script: { type: "string" } } }],
      [
        "cad_diff",
        {
          type: "object",
          properties: {
            file,
            section: { type: "string", enum: ["by_layer", "takeoff_layers", "takeoff_blocks", "clusters", "text_changes"] },
            offset: { type: "integer" },
          },
        },
      ],
      [
        "cad_tables",
        {
          type: "object",
          properties: {
            file,
            table: { type: "integer", minimum: 0 },
            offset: { type: "integer", minimum: 0 },
            limit: { type: "integer", minimum: 1 },
          },
        },
      ],
      ["cad_grep", { type: "object", required: ["query"], properties: { file, query: { type: "string" } } }],
      [
        "cad_focus",
        {
          type: "object",
          properties: {
            file,
            layout: { type: "string" },
            bbox: { type: "array", items: { type: "number" }, minItems: 4, maxItems: 4 },
            rotation: { type: "number" },
            camera_3d: {
              type: "object",
              properties: {
                preset: { type: "string", enum: ["iso", "top", "bottom", "front", "back", "left", "right"] },
                azimuth: { type: "number" },
                elevation: { type: "number" },
                distance_factor: { type: "number" },
                target: { type: "array", items: { type: "number" }, minItems: 3, maxItems: 3 },
                edges: { type: "boolean" },
                part_id: { type: "string" },
              },
            },
            capture: { type: "boolean" },
            note: { type: "string" },
          },
        },
      ],
      [
        "cad_markup_add",
        {
          type: "object",
          required: ["kind", "geometry", "points"],
          properties: {
            file,
            kind: { type: "string", enum: ["C", "MC", "SC", "SP", "DL", "L", "EF", "RE", "RFI", "RV", "LN"] },
            geometry: { type: "string", enum: ["point", "line", "polygon"] },
            points: {
              type: "array",
              minItems: 1,
              items: { type: "array", items: { type: "number" }, minItems: 2, maxItems: 2 },
            },
            member: { type: "string" },
            note: { type: "string" },
          },
        },
      ],
      [
        "cad_create_2d",
        {
          type: "object",
          required: ["file", "entities"],
          properties: {
            file: { ...file, description: "Output .dxf file name (e.g. cable-bridge.dxf)" },
            unit,
            append: { type: "boolean", description: "If true, append layers and entities onto the existing agent-generated tab with this file name so the user watches it build stage by stage." },
            layers: {
              type: "array",
              items: {
                type: "object",
                required: ["name"],
                properties: {
                  name: file,
                  color: { type: "integer", minimum: 1, maximum: 255, description: "AutoCAD ACI color: 1=red, 2=yellow, 3=green, 4=cyan, 5=blue, 6=magenta, 7=white, 8=gray, 30=orange" },
                },
              },
            },
            entities: {
              type: "array",
              minItems: 1,
              items: {
                type: "object",
                required: ["type"],
                properties: {
                  type: { type: "string", enum: ["line", "polyline", "rect", "circle", "arc", "text", "dim"] },
                  layer: file,
                  ...Object.fromEntries(["x1", "y1", "x2", "y2", "x", "y", "w", "h", "cx", "cy", "r", "height", "rotation", "offset"].map((key) => [key, number])),
                  points: { type: "array", minItems: 2, items: tuple(2) },
                  closed: { type: "boolean" },
                  start_deg: { ...number, description: "Counter-clockwise start angle in degrees" },
                  end_deg: { ...number, description: "Counter-clockwise end angle in degrees" },
                  text: file,
                },
              },
            },
          },
        },
      ],
      [
        "cad_create_3d",
        {
          type: "object",
          required: ["file", "parts"],
          properties: {
            file: { ...file, description: "Output .stl file name (e.g. cable-bridge.stl)" },
            unit,
            append: { type: "boolean", description: "If true, append new parts onto the existing agent-generated 3D tab with this file name for live multi-stage assembly." },
            parts: {
              type: "array",
              minItems: 1,
              items: {
                type: "object",
                required: ["type"],
                properties: {
                  name: file,
                  color: { ...file, description: "Hex RGB color like #c84b31, #3b6ea5, #d4a437, #475569" },
                  type: { type: "string", enum: ["box", "cylinder", "tube", "cone", "sphere", "extrude", "revolve", "mesh"] },
                  ...Object.fromEntries(["size", "center", "translate", "rotate_deg"].map((key) => [key, tuple(3)])),
                  ...Object.fromEntries(["radius", "outer_radius", "inner_radius", "bottom_radius", "top_radius", "height"].map((key) => [key, number])),
                  segments: { type: "integer", minimum: 8, maximum: 64 },
                  axis: { type: "string", enum: ["x", "y", "z"] },
                  from: { ...tuple(3), description: "For cylinder strut/cable: start point [x,y,z]" },
                  to: { ...tuple(3), description: "For cylinder strut/cable: end point [x,y,z]" },
                  profile: { type: "array", items: tuple(2), description: "For extrude/revolve only: 2D polygon [[x,y],...] or radial profile [[r,z],...]" },
                  depth: { ...number, description: "For extrude only" },
                  z0: { ...number, description: "For extrude only" },
                  vertices: { type: "array", items: tuple(3), description: "For mesh only: 3D vertices [[x,y,z],...]" },
                  faces: { type: "array", items: tuple(3, { type: "integer", minimum: 0 }), description: "For mesh only: triangle index triples [[i,j,k],...]" },
                },
              },
            },
          },
        },
      ],
      [
        "cad_query",
        {
          type: "object",
          properties: {
            file,
            layer: file,
            kind: file,
            block_name: file, color_aci: { type: "integer", minimum: 1, maximum: 255 },
            linetype: file, attr_tag: file, attr_value: file,
            text: file,
            bbox: { type: "array", items: number, description: "[min_x, min_y, max_x, max_y]" },
            limit: { type: "integer", minimum: 1 },
            offset: { type: "integer", minimum: 0 },
          },
        },
      ],
      [
        "cad_edit",
        {
          type: "object",
          required: ["operations"],
          properties: {
            file,
            operations: {
              type: "array",
              minItems: 1,
              items: {
                type: "object",
                required: ["op"],
                properties: {
                  op: { type: "string", enum: EDIT_OPS },
                  layer: file,
                  ...Object.fromEntries(["x1", "y1", "x2", "y2"].map((key) => [key, number])),
                  points: { type: "array", items: { type: "array", items: number }, description: "For add_polyline or add_revcloud: [[x, y], ...]" },
                  arc_length: number, bulge: number, tag: file,
                  closed: { type: "boolean" },
                  ...Object.fromEntries(["x", "y", "w", "h", "cx", "cy", "r", "start_deg", "end_deg", "height", "rotation_deg"].map((key) => [key, number])),
                  text: file,
                  handles: { type: "array", items: file, description: "edit_handle values from cad_query" },
                  handle: file,
                  ...Object.fromEntries(["dx", "dy", "angle_deg", "factor"].map((key) => [key, number])),
                  keep_source: { type: "boolean" },
                  grip_index: { type: "integer", minimum: 0 },
                  ...Object.fromEntries(EDIT_FIELDS_V17.number.map((key) => [key, number])),
                  ...Object.fromEntries(EDIT_FIELDS_V17.string.map((key) => [key, file])),
                  ...Object.fromEntries(EDIT_FIELDS_V17.boolean.map((key) => [key, { type: "boolean" }])),
                  ...Object.fromEntries(EDIT_FIELDS_V17.count.map((key) => [key, { type: "integer", minimum: 1 }])),
                  ...Object.fromEntries(EDIT_FIELDS_V17.point.map((key) => [key, { type: "array", items: number, description: "[x, y]" }])),
                  ...Object.fromEntries(EDIT_FIELDS_V17.handles.map((key) => [key, { type: "array", items: file }])),
                  ...Object.fromEntries(V20.number.map((key) => [key, number])),
                  ...Object.fromEntries(V20.string.map((key) => [key, file])),
                  ...Object.fromEntries(V20.boolean.map((key) => [key, { type: "boolean" }])),
                  ...Object.fromEntries(V20.point.map((key) => [key, { type: "array", items: number, description: "[x, y]" }])),
                  ...Object.fromEntries(V20.layers.map((key) => [key, { type: "array", items: file }])),
                  clip_polygon: { type: "array", items: { type: "array", items: number, description: "[x, y]" } },
                  clip_circle: { type: "array", items: number, description: "[cx, cy, radius]" },
                  attdefs: { type: "array", items: { type: "object", required: ["tag", "pos"], properties: {
                    tag: file, pos: { type: "array", items: number, description: "[x, y]" },
                    prompt: file, default_value: file, height: number, invisible: { type: "boolean" },
                  } } },
                  attr_values: { type: "array", items: { type: "object", required: ["tag", "value"], properties: { tag: file, value: file } } },
                  crossing_box: { type: "array", items: number, description: "[min_x, min_y, max_x, max_y]" },
                  boundary: { type: "array", items: { type: "array", items: number }, description: "For add_hatch: [[x, y], ...]" },
                },
              },
            },
          },
        },
      ],
      ["cad_extrude_3d", {
        type: "object",
        properties: {
          file, wall_height_mm: number, wall_thickness_mm: number, door_height_mm: number,
          window_sill_mm: number, window_head_mm: number, include_slab: { type: "boolean" },
          slab_thickness_mm: number, wall_layers: layers, column_layers: layers, door_layers: layers, window_layers: layers,
        },
      }],
      ["cad_coord", {
        type: "object", required: ["mode"],
        properties: {
          mode: { type: "string", enum: ["layers", "run"] },
          file, overlay_file: file, lang: { type: "string", enum: ["en", "ko"] },
          roles_confirmed: bool, base_layers: overrides, overlay_layers: overrides,
          rules: {
            type: "array", items: {
              type: "string", enum: [
                "arch-struct-column-diff", "shaft-alignment-diff", "service-column-overlap", "riser-struct-overlap",
                "service-beam-and-wall-query", "fire-compartment-crossing", "fire-boundary-continuity",
                "elec-wet-gas-room-query", "insul-continuity-query", "ev-charger-clearance", "fire-zone-area-limit",
                "legacy-fire-door-term", "hydrant-coverage-25m", "insul-table3-check",
              ],
            },
          },
          align_tol_mm: number, size_tol_mm: number, match_radius_mm: number, cluster_radius_mm: number,
          premises: {
            type: "object", properties: {
              floor: string, base_revision: string, overlay_revision: string,
              permit_application_date: string, housing_approval_application_date: string, housing_units: { type: "integer" },
              overlay_same_floor_scale_aligned: bool, shaft_floor_to_floor: bool, services_real_route_confirmed: bool,
              risers_through_floor_confirmed: bool, article46_1_applies: bool, centerline_boundary_confirmed: bool,
              floor_band: { type: "string", enum: ["up_to10_f", "floor11_plus"] },
              has_auto_extinguishing: bool, non_combustible_interior_finish: bool, no_article46_2_exemption: bool,
              self_propelled_underground_parking: bool, ev_kec_2026_applies: bool, ev_same_floor_confirmed: bool,
              ev_measurement_origin_confirmed: bool, hydrant_set_complete: bool,
              energy_region: { type: "string", enum: ["jungbu1", "jungbu2", "nambu", "jeju"] },
              condensation_region: { type: "string", enum: ["jungbu1", "jungbu2", "nambu"] },
              insulation_checks: {
                type: "array", items: {
                  type: "object", required: ["label", "assembly", "exposure", "residential_apt", "grade", "thickness_mm"],
                  properties: {
                    label: string, assembly: { type: "string", enum: ["exterior_wall", "top_roof", "lowest_floor", "heated_interfloor"] },
                    exposure: { type: "string", enum: ["direct", "indirect"] },
                    residential_apt: bool, underfloor_heating: bool,
                    grade: { type: "string", enum: ["ga", "na", "da", "ra"] }, thickness_mm: number,
                    source_ref: {
                      type: "object", required: ["source", "handle", "leaf_handle", "instance_path", "layer", "role"],
                      properties: {
                        source: { type: "string", enum: ["base", "overlay", "cross"] }, handle: string, leaf_handle: string,
                        instance_path: { type: "array", items: tuple(3, { type: "integer" }) }, layer: string, role,
                      },
                    },
                  },
                },
              },
              plenum: {
                type: "object", properties: { floor_height_mm: number, beam_depth_mm: number, ceiling_height_mm: number, duct_height_mm: number },
              },
            },
          },
          offset: { type: "integer", minimum: 0 }, limit: { type: "integer", minimum: 1 },
        },
      }],
    ],
  );
  for (const tool of BYOK_TOOLS) {
    assert.deepEqual(Object.keys(tool), ["name", "description", "parameters"]);
    assert.ok(tool.description.length > 20, tool.name);
  }
});

test("selection context preserves all handles, optional properties and the selected 3D part", () => {
  const file = "floor.dwg";
  const items = Array.from({ length: 31 }, (_, i) => ({ handle: (256 + i).toString(16) }));
  items[0] = { handle: "100", type: "line", layer: "A-WALL", bbox: [0, 0, 8.25, 3] };
  items[30] = { handle: "11e", type: "text", text: '방화문 "A"\n900' };
  const selection = { file, layout: "Model", items };
  assert.equal(formatSelectionContext(selection), "CAD selection " + JSON.stringify(selection));
  assert.equal(formatSelectionContext({ file, items: [] }), "");
  assert.equal(formatSelectionContext({ file }), "");
  const part3d = { part_id: "p1", name: "Wall", bbox: [-1, 0, 0, 5, 2, 8] };
  assert.equal(formatSelectionContext({ file, items: [], part3d }), "CAD selection " + JSON.stringify({ file, part3d }));
});

test("review presets clarify sketches, review details and coordination, and inspect both 3D views", async () => {
  const { sketch, detail, coord, extrude } = REVIEW_PRESETS;
  const notices = {
    en: "Compares 2D plan geometry and supplied premises only; does not determine structural safety or statutory compliance.",
    ko: "평면 도면의 겹침과 입력된 조건만 비교합니다. 구조 안전과 법규 적합 여부는 판정하지 않습니다.",
  };
  const { calls } = await run("openai", [openaiText("ok")]);
  const { instructions } = calls[0].body;
  for (const lang of ["en", "ko"]) {
    assert.match(sketch[lang], /(?:numbered|번호).+?(?:immediate|즉시).+?cad_markup_add.+?OPENING \?.+?cad_create_2d.+?cad_extrude_3d/s);
    for (const prompt of [detail[lang], coord[lang], instructions]) {
      assert.equal(prompt.split(notices[lang]).length, 2);
    }
    assert.doesNotMatch(detail[lang], /cad_lint/);
    assert.match(detail[lang], /(?:ask|질문).*(?:building use|용도).*500.*(?:application dates|신청일).*(?:project spec|공사시방서)/);
    assert.match(detail[lang], /(?:Energy Saving Standards|에너지절약설계기준).*2026-06-26.*(?:Condensation Prevention|결로방지)/);
    assert.match(detail[lang], /1:5.*1:10.*cad_info.*cad_query.*cad_focus\(capture: true\)/);
    assert.ok(detail[lang].includes('cad_coord(mode: "run", rules: ["insul-continuity-query", "insul-table3-check"])'));
    assert.match(detail[lang], /(?:vapor barrier|방습층).*(?:overlap|중첩).*(?:fire-spread-prevention band|화재확산방지구조).*(?:firestop|내화채움)/);
    assert.match(detail[lang], /\[KCS .*?(?:project spec prevails|공사시방서 우선)\].*cad_markup_add\(kind: "RV" \| "RFI"\)/);
    assert.match(coord[lang], /cad_coord\(mode: "layers"\).*roles_confirmed: true.*cad_coord\(mode: "run"\)/);
    assert.match(coord[lang], /0(?: items|건).*(?:coverage|검사 범위).*(?:unclassified|미분류).*(?:skipped rules|건너뛴 규칙).*(?:missing premises|누락된 조건)/);
    assert.match(coord[lang], /Tier A.*confirmed_overlap.*alignment_mismatch.*Tier B.*coordination_query.*missing_info.*cad_markup_add\(kind: "RFI"\)/);
    assert.match(coord[lang], /cad_focus/);
    assert.match(coord[lang], /neutral questions by trade.*legal fault|질의 대상\(초안\).*공종별.*중립.*법적 책임/);
    assert.match(extrude[lang], /cad_extrude_3d.*cad_focus.*camera_3d.*azimuth: 35.*elevation: 24.*capture: true.*azimuth: 145/);
  }
  assert.match(instructions, /numbered questions.*confirmation.*immediate draft.*cad_create_2d.*cad_extrude_3d/);
  assert.doesNotMatch(instructions, /cad_lint.*compliance/i);
  assert.match(instructions, /cad_coord\(mode: "layers"\).*cad_coord\(mode: "run"\).*0 items.*coverage.*unclassified.*skipped rules/);
  assert.match(instructions, /Never declare compliance.*assign fault.*which drawing governs/);
});

test("demo serializes once and checks the complete UTF-8 payload at exactly 6 MiB", () => {
  const limit = 6_291_456;
  const text = "도면" + "x".repeat(limit - Buffer.byteLength(JSON.stringify({ text: "도면" })));
  let count = 0;
  const payload = serializeRequestBody("demo", { toJSON() { count++; return { text }; } });
  assert.equal(count, 1);
  assert.equal(Buffer.byteLength(payload), limit);
  const over = { text: text + "x" };
  assert.throws(() => serializeRequestBody("demo", over), /6 MiB.*Remove images/);
  assert.equal(Buffer.byteLength(serializeRequestBody("openrouter", over)), 6_291_457);
});

test("demo checks the whole conversation before fetch, including captures on later turns", async () => {
  // The site adds demo at sync time. Exercise its Chat Completions path in an isolated module.
  const source = readFileSync(new URL("./agent-byok.js", import.meta.url), "utf8").replaceAll("\r\n", "\n");
  assert.ok(source.includes("export const BYOK_PROVIDERS = {\n  openai:"));
  assert.ok(source.includes("const ADAPTERS = {\n  openai: {"));
  const code = source + "\nADAPTERS.demo = ADAPTERS.openrouter;";
  const agent = await import("data:text/javascript;base64," + Buffer.from(code).toString("base64"));
  const { fetchImpl, calls } = fakeFetch([chatCalls(["a", "cad_focus", { capture: true }])]);
  const events = [];
  await assert.rejects(agent.runByokAgent({
    provider: "demo", model: "test", messages: ASK, fetchImpl,
    executeTool: () => ({ json: {}, pngBase64: "A".repeat(6_291_456) }),
    onEvent: (event) => events.push(event),
  }), /6 MiB/);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].body.model, "test");
  assert.equal(events.at(-1).type, "error");
});

const sketches = [
  { mediaType: "image/png", base64: PNG, name: "plan.png" },
  { mediaType: "image/jpeg", base64: "/9j/" },
  { mediaType: "image/webp", base64: "UklGRg==" },
  { mediaType: "image/png", base64: "YWJj" },
];
for (const [provider, reply, image] of [
  ["openrouter", chatText("ok"), (url) => ({ type: "image_url", image_url: { url } })],
  ["openai", openaiText("ok"), (url) => ({ type: "input_image", image_url: url })],
  ["anthropic", claude("end_turn", { type: "text", text: "ok" }),
    (_, media_type, data) => ({ type: "image", source: { type: "base64", media_type, data } })],
  ["gemini", gemini({ text: "ok" }), (_, mimeType, data) => ({ inlineData: { mimeType, data } })],
]) {
  test(`${provider}: user images preserve order and MIME types alongside text-only history`, async () => {
    const text = "도면 검토";
    const messages = [
      { role: "user", text: "Hi", images: [] },
      { role: "assistant", text: "Hello" },
      { role: "user", text, images: sketches },
    ];
    const { calls: [{ body }] } = await run(provider, [reply], { messages });
    const parts = sketches.map(({ mediaType, base64 }) => image(`data:${mediaType};base64,${base64}`, mediaType, base64));
    if (provider === "gemini") {
      assert.deepEqual(body.contents, [
        { role: "user", parts: [{ text: "Hi" }] },
        { role: "model", parts: [{ text: "Hello" }] },
        { role: "user", parts: [{ text }, ...parts] },
      ]);
    } else {
      const type = provider === "openai" ? "input_text" : "text";
      assert.deepEqual(body.input ?? body.messages.slice(provider === "openrouter" ? 1 : 0), [
        { role: "user", content: "Hi" },
        { role: "assistant", content: "Hello" },
        { role: "user", content: [{ type, text }, ...parts] },
      ]);
    }
  });
}

test("cad_lint profile, script lines and revcloud fields reach the viewer unchanged", async () => {
  const file = "floor.dwg";
  const lint = { file, profile: "compliance" };
  const script = { file, script: "LINE\n0,0\n1,0\n\n" };
  const edit = { file, operations: [{ op: "add_revcloud", points: [[0, 0], [4, 0], [0, 3]], tag: "A", arc_length: 1, bulge: 0.5 }] };
  const { toolCalls } = await run("openai", [
    openaiCalls(["a", "cad_lint", lint], ["b", "cad_script", script], ["c", "cad_edit", edit]), openaiText("ok"),
  ]);
  assert.deepEqual(toolCalls, [
    { name: "cad_lint", args: lint }, { name: "cad_script", args: script }, { name: "cad_edit", args: edit },
  ]);
});

test("OpenAI Responses API: encrypted reasoning, tool call, inline image capture, then the answer", async () => {
  const focus = { camera_3d: { azimuth: 120, elevation: 25 }, capture: true };
  const reasoning = { id: "rs_1", type: "reasoning", summary: [], encrypted_content: "enc-tok" };
  const unencrypted = { id: "rs_drop", type: "reasoning", summary: [] };
  const fc = { id: "fc_1", type: "function_call", call_id: "call_1", name: "cad_focus", arguments: JSON.stringify(focus) };
  const { result, calls, events, toolCalls } = await run(
    "openai",
    [{ body: { status: "completed", output: [unencrypted, reasoning, fc] } }, openaiText("A bracket with two holes.")],
    {
      model: "gpt-6.3-astra",
      tool: () => ({ json: { focused: true }, pngBase64: PNG }),
      messages: [...ASK, { role: "assistant", text: "One STEP file." }, { role: "user", text: "Show it." }],
    },
  );

  assert.deepEqual(result, { text: "A bracket with two holes.", turns: 2 });
  assert.deepEqual(toolCalls, [{ name: "cad_focus", args: focus }]);
  assert.equal(calls.length, 2);
  for (const call of calls) {
    assert.equal(call.url, "https://api.openai.com/v1/responses");
    assert.equal(call.method, "POST");
    assert.deepEqual(call.headers, { "Content-Type": "application/json", Authorization: "Bearer sk-test" });
    assert.equal(call.body.model, "gpt-6.3-astra");
    assert.equal(call.body.store, false);
    assert.deepEqual(call.body.include, ["reasoning.encrypted_content"]);
    assert.match(call.body.instructions, /cad_viewer_state/);
    assert.match(call.body.instructions, /camera_3d/);
    assert.match(call.body.instructions, /capture: true/);
    assert.match(call.body.instructions, /360/);
    assert.match(call.body.instructions, /cad_create_2d .* cad_create_3d .* append: true/);
    assert.match(call.body.instructions, /file name returned by the tool/);
    assert.deepEqual(
      call.body.tools,
      BYOK_TOOLS.map((tool) => ({ type: "function", ...tool, strict: false })),
    );
  }

  const [first, second] = calls.map((call) => call.body.input);
  assert.deepEqual(first, [
    { role: "user", content: "What is open?" },
    { role: "assistant", content: "One STEP file." },
    { role: "user", content: "Show it." },
  ]);
  assert.deepEqual(second.slice(0, first.length), first);
  assert.deepEqual(second.slice(first.length), [
    reasoning,
    fc,
    {
      type: "function_call_output",
      call_id: "call_1",
      output: [
        { type: "input_text", text: '{"focused":true}' },
        { type: "input_image", image_url: "data:image/png;base64," + PNG },
      ],
    },
  ]);

  assert.deepEqual(events.map((event) => event.type), ["tool_start", "tool_end", "text"]);
  assert.deepEqual(events[0], { type: "tool_start", name: "cad_focus", args: focus });
  assert.equal(events[1].name, "cad_focus");
  assert.match(events[1].summary, /^16 chars \+ image$/);
  assert.deepEqual(events[2], { type: "text", text: "A bracket with two holes." });
});

test("OpenAI Responses API: parallel tool calls replay output items before each function_call_output", async () => {
  const { calls, toolCalls } = await run(
    "openai",
    [openaiCalls(["a", "cad_focus", { capture: true }], ["b", "cad_info", {}], ["c", "cad_viewer_state", ""]), openaiText("ok")],
    { tool: (name) => (name === "cad_focus" ? { json: { n: 1 }, pngBase64: PNG } : { json: { name } }) },
  );
  assert.deepEqual(toolCalls.map((call) => call.args), [{ capture: true }, {}, {}]);
  assert.deepEqual(
    calls[1].body.input.slice(1).map((item) => `${item.type}:${item.call_id}`),
    ["function_call:a", "function_call:b", "function_call:c", "function_call_output:a", "function_call_output:b", "function_call_output:c"],
  );
});

test("OpenAI Responses API: arguments that are not JSON answer the model with an error", async () => {
  const { calls, events, toolCalls } = await run("openai", [openaiCalls(["a", "cad_grep", '{"query": "PI']), openaiText("ok")]);
  assert.deepEqual(toolCalls, []);
  assert.deepEqual(events[0], { type: "tool_start", name: "cad_grep", args: {} });
  assert.match(events[1].summary, /^error: invalid tool arguments/);
  assert.match(JSON.parse(calls[1].body.input.at(-1).output).error, /^invalid tool arguments/);
});

test("OpenRouter Chat Completions: every tool message follows the assistant turn before any capture, and cut replies stop cleanly", async () => {
  const { calls, toolCalls } = await run(
    "openrouter",
    [chatCalls(["a", "cad_focus", { capture: true }], ["b", "cad_info", {}]), chatText("ok")],
    { tool: (name) => (name === "cad_focus" ? { json: { n: 1 }, pngBase64: PNG } : { json: { name } }) },
  );
  assert.equal(calls[0].url, "https://openrouter.ai/api/v1/chat/completions");
  assert.deepEqual(toolCalls.map((call) => call.args), [{ capture: true }, {}]);
  assert.deepEqual(
    calls[1].body.messages.slice(2).map((message) => message.tool_call_id ?? message.role),
    ["assistant", "a", "b", "user"],
  );

  const cut = {
    body: {
      choices: [
        {
          finish_reason: "length",
          message: {
            role: "assistant",
            content: "Partial review.",
            tool_calls: [{ id: "a", type: "function", function: { name: "cad_diff", arguments: '{"sec' } }],
          },
        },
      ],
    },
  };
  const cutRun = await run("openrouter", [cut]);
  assert.deepEqual(cutRun.toolCalls, []);
  assert.deepEqual(cutRun.events, [
    { type: "text", text: "Partial review." },
    { type: "error", message: "Model stopped at the output token limit before finishing (finish_reason: length)" },
  ]);
});

test("Anthropic: browser headers, no sampling or forced tool, thinking kept, capture in the tool result", async () => {
  const thinking = { type: "thinking", thinking: "", signature: "sig-abc" };
  const said = { type: "text", text: "Let me look." };
  const use = { type: "tool_use", id: "toolu_1", name: "cad_focus", input: { camera_3d: { preset: "iso" }, capture: true } };
  const { result, calls, events, toolCalls } = await run(
    "anthropic",
    [claude("tool_use", thinking, said, use), claude("end_turn", { type: "thinking", thinking: "", signature: "sig-def" }, { type: "text", text: "It is a bracket." })],
    { tool: () => ({ json: { focused: true }, pngBase64: PNG }), model: "claude-opus-5-6" },
  );

  assert.deepEqual(result, { text: "It is a bracket.", turns: 2 });
  assert.deepEqual(toolCalls, [{ name: "cad_focus", args: use.input }]);
  for (const call of calls) {
    assert.equal(call.url, "https://api.anthropic.com/v1/messages");
    assert.deepEqual(call.headers, {
      "Content-Type": "application/json",
      "x-api-key": "sk-test",
      "anthropic-version": "2023-06-01",
      "anthropic-dangerous-direct-browser-access": "true",
    });
    assert.deepEqual(Object.keys(call.body).sort(), ["max_tokens", "messages", "model", "system", "tools"]);
    assert.equal("temperature" in call.body, false);
    assert.equal("tool_choice" in call.body, false);
    assert.equal(call.body.model, "claude-opus-5-6");
    assert.equal(call.body.max_tokens, 16000);
    assert.match(call.body.system, /cad_viewer_state/);
    assert.deepEqual(
      call.body.tools,
      BYOK_TOOLS.map(({ name, description, parameters }) => ({ name, description, input_schema: parameters })),
    );
  }
  assert.deepEqual(calls[0].body.messages, [{ role: "user", content: "What is open?" }]);
  assert.deepEqual(calls[1].body.messages, [
    { role: "user", content: "What is open?" },
    { role: "assistant", content: [thinking, said, use] },
    {
      role: "user",
      content: [
        {
          type: "tool_result",
          tool_use_id: "toolu_1",
          content: [
            { type: "text", text: '{"focused":true}' },
            { type: "image", source: { type: "base64", media_type: "image/png", data: PNG } },
          ],
        },
      ],
    },
  ]);
  assert.deepEqual(events.map((event) => event.type), ["text", "tool_start", "tool_end", "text"]);
});

test("Anthropic: parallel tool calls return in one user message, a failed one flagged", async () => {
  const uses = ["toolu_1", "toolu_2"].map((id, i) => ({ type: "tool_use", id, name: i ? "cad_lint" : "cad_info", input: {} }));
  const { calls, events } = await run("anthropic", [claude("tool_use", ...uses), claude("end_turn", { type: "text", text: "done" })], {
    tool: (name) => {
      if (name === "cad_lint") throw new Error("no drawing is open");
      return { json: { unit: "mm" } };
    },
  });
  assert.deepEqual(calls[1].body.messages.at(-1), {
    role: "user",
    content: [
      { type: "tool_result", tool_use_id: "toolu_1", content: [{ type: "text", text: '{"unit":"mm"}' }] },
      { type: "tool_result", tool_use_id: "toolu_2", content: [{ type: "text", text: '{"error":"no drawing is open"}' }], is_error: true },
    ],
  });
  assert.deepEqual(events[3], { type: "tool_end", name: "cad_lint", summary: "error: no drawing is open" });
});

for (const stop of ["refusal", "max_tokens"]) {
  test(`Anthropic: stop_reason ${stop} is an error event and runs no tool`, async () => {
    const use = { type: "tool_use", id: "toolu_1", name: "cad_info", input: {} };
    const { result, calls, events, toolCalls } = await run("anthropic", [claude(stop, { type: "text", text: "Partial" }, use)]);
    assert.deepEqual(result, { text: "Partial", turns: 1 });
    assert.equal(calls.length, 1);
    assert.deepEqual(toolCalls, []);
    assert.deepEqual(events.map((event) => event.type), ["text", "error"]);
    assert.match(events[1].message, new RegExp(stop));
  });
}

test("Gemini: key header, clean declarations, functionResponse and the capture as inlineData", async () => {
  const call = { functionCall: { name: "cad_focus", args: { camera_3d: { azimuth: 240 }, capture: true } }, thoughtSignature: "sig-1" };
  const { result, calls, events, toolCalls } = await run(
    "gemini",
    [gemini({ text: "Looking." }, call), gemini({ text: "hidden", thought: true }, { text: "A bracket." })],
    { tool: () => ({ json: { focused: true }, pngBase64: PNG }), model: "models/gemini 3" },
  );

  assert.deepEqual(result, { text: "A bracket.", turns: 2 });
  assert.deepEqual(toolCalls, [{ name: "cad_focus", args: call.functionCall.args }]);
  for (const request of calls) {
    assert.equal(request.url, "https://generativelanguage.googleapis.com/v1beta/models/models%2Fgemini%203:generateContent");
    assert.deepEqual(request.headers, { "Content-Type": "application/json", "x-goog-api-key": "sk-test" });
    assert.doesNotMatch(JSON.stringify(request.body), /additionalProperties/);
    assert.match(request.body.systemInstruction.parts[0].text, /cad_viewer_state/);
    const declarations = request.body.tools[0].functionDeclarations;
    assert.equal(request.body.tools.length, 1);
    assert.deepEqual(
      declarations,
      BYOK_TOOLS.map(({ name, description, parameters }) =>
        name === "cad_viewer_state" ? { name, description } : { name, description, parameters },
      ),
    );
  }
  assert.deepEqual(calls[0].body.contents, [{ role: "user", parts: [{ text: "What is open?" }] }]);
  assert.deepEqual(calls[1].body.contents.slice(1), [
    { role: "model", parts: [{ text: "Looking." }, call] },
    {
      role: "user",
      parts: [
        { functionResponse: { name: "cad_focus", response: { focused: true } } },
        { inlineData: { mimeType: "image/png", data: PNG } },
      ],
    },
  ]);
  assert.deepEqual(events.map((event) => event.type), ["text", "tool_start", "tool_end", "text"]);
});

test("Gemini: every schema node of the sixteen declarations holds only the keywords Gemini takes", async () => {
  const { calls } = await run("gemini", [gemini({ text: "ok" })]);
  const keywords = new Set(["type", "description", "enum", "properties", "required", "items", "minimum", "maximum", "minItems", "maxItems"]);
  const types = new Set(["string", "number", "integer", "boolean", "array", "object"]);
  let nodes = 0;
  // The keys of a `properties` map are names the tool gives, not keywords: each of its values is a schema.
  const walk = (schema, path) => {
    nodes += 1;
    assert.ok(types.has(schema.type), `${path}.type`);
    assert.equal(schema.type === "array", "items" in schema, `${path}.items`);
    assert.equal(schema.type === "object", "properties" in schema, `${path}.properties`);
    for (const key of Object.keys(schema)) assert.ok(keywords.has(key), `${path}.${key}`);
    for (const [name, child] of Object.entries(schema.properties ?? {})) walk(child, `${path}.properties.${name}`);
    if (schema.items) walk(schema.items, `${path}.items`);
  };
  const declarations = calls[0].body.tools[0].functionDeclarations;
  assert.deepEqual(declarations.map(({ name }) => name), BYOK_TOOLS.map(({ name }) => name));
  assert.equal(declarations.length, 16);
  for (const { name, parameters } of declarations) if (parameters) walk(parameters, name);
  const coord = declarations.find(({ name }) => name === "cad_coord");
  assert.deepEqual(coord, BYOK_TOOLS.find(({ name }) => name === "cad_coord"));
  // cad_diff pages by a flat schema: its section and offset are declared, and nothing is closed off.
  const diff = declarations.find(({ name }) => name === "cad_diff").parameters;
  assert.deepEqual(Object.keys(diff.properties), ["file", "section", "offset"]);
  assert.equal(diff.properties.section.enum.length, 5);
  assert.doesNotMatch(JSON.stringify(BYOK_TOOLS.find(({ name }) => name === "cad_diff")), /additionalProperties|limit|has_more|next_offset/);
  // cad_create_3d alone has 40 nodes: the walk went below the first level.
  assert.ok(nodes > 100, String(nodes));
  assert.throws(() => walk({ type: "object", properties: { type: { type: "string", const: "box" } } }, "probe"), /probe\.properties\.type\.const/);
  assert.throws(() => walk({ type: "array", items: { type: "number", exclusiveMinimum: 0 } }, "probe"), /probe\.items\.exclusiveMinimum/);
});

test("cad_edit is one flat schema over the fields of the 49 EditOps, with no union and no size on an optional array", () => {
  const { parameters } = BYOK_TOOLS.find(({ name }) => name === "cad_edit");
  const op = parameters.properties.operations.items;
  assert.deepEqual(op.properties.op.enum, EDIT_OPS);
  assert.equal(BYOK_TOOLS.length, 16);
  assert.equal(EDIT_OPS.length, 49);
  // Every field of every EditOp of src/edit.rs, and nothing else: serde reads the batch as it is sent.
  assert.deepEqual(
    Object.keys(op.properties).sort(),
    [
      "op", "layer", "x1", "y1", "x2", "y2", "points", "closed", "x", "y", "w", "h", "cx", "cy", "r", "start_deg", "end_deg",
      "height", "rotation_deg", "text", "handles", "dx", "dy", "angle_deg", "factor", "keep_source", "handle", "grip_index",
      ...Object.values(V20).flat(), "attdefs", "attr_values", "clip_polygon", "clip_circle",
      ...Object.values(EDIT_FIELDS_V17).flat(), "crossing_box", "boundary", "arc_length", "bulge", "tag",
    ].sort(),
  );
  // Only the tag is required: which other fields an op needs depends on the op, which a flat schema cannot say.
  assert.deepEqual(op.required, ["op"]);
  assert.doesNotMatch(JSON.stringify(parameters), /oneOf|anyOf|allOf|additionalProperties|\$ref|"const"/);
  // operations is required, so it may say it is not empty. The arrays inside an op are optional and carry no size.
  assert.equal(parameters.properties.operations.minItems, 1);
  assert.doesNotMatch(JSON.stringify(op), /minItems|maxItems/);
  assert.doesNotMatch(JSON.stringify(BYOK_TOOLS.find(({ name }) => name === "cad_query")), /oneOf|anyOf|additionalProperties|minItems|maxItems/);
});

test("Gemini: the cad_edit declaration as it is sent lists the 49 ops under the strict schema rules", async () => {
  const { calls } = await run("gemini", [gemini({ text: "ok" })]);
  // What goes over the wire: the request body as the JSON text Gemini parses.
  const sent = JSON.parse(JSON.stringify(calls[0].body));
  const declarations = sent.tools[0].functionDeclarations;
  assert.equal(declarations.length, 16);
  const edit = declarations.filter(({ name }) => name === "cad_edit");
  assert.equal(edit.length, 1);
  const op = edit[0].parameters.properties.operations.items;
  assert.deepEqual(op.properties.op.enum, EDIT_OPS);
  assert.equal(new Set(op.properties.op.enum).size, 49);
  for (const name of EDIT_OPS.slice(15)) assert.match(edit[0].description, new RegExp(`\\b${name} \\(`), name);
  // Every node has one type that Gemini knows, an array says what it holds, and no node is a union or closed off.
  const types = new Set(["string", "number", "integer", "boolean", "array", "object"]);
  let nodes = 0;
  const strict = (schema, path) => {
    nodes += 1;
    assert.ok(types.has(schema.type), `${path}.type`);
    assert.equal(schema.type === "array", "items" in schema, `${path}.items`);
    assert.equal(schema.type === "object", "properties" in schema, `${path}.properties`);
    for (const [name, child] of Object.entries(schema.properties ?? {})) strict(child, `${path}.properties.${name}`);
    if (schema.items) strict(schema.items, `${path}.items`);
  };
  strict(edit[0].parameters, "cad_edit");
  // All 102 fields, including the nested attribute arrays, are walked.
  assert.equal(Object.keys(op.properties).length, 102);
  assert.ok(nodes > 102, String(nodes));
  const text = JSON.stringify(edit[0].parameters);
  assert.doesNotMatch(text, /oneOf|anyOf|allOf|additionalProperties|\$ref|"const"|"nullable"/);
  assert.doesNotMatch(JSON.stringify(op), /minItems|maxItems/);
  assert.deepEqual(op.required, ["op"]);
});

test("Gemini: assistant history is the model role, ids echo back, a list result goes under result", async () => {
  const { calls } = await run(
    "gemini",
    [gemini({ functionCall: { id: "fc_1", name: "cad_lint", args: {} } }, { functionCall: { name: "cad_info" } }), gemini({ text: "ok" })],
    { tool: (name) => ({ json: name === "cad_lint" ? [{ rule: "layer0" }] : { unit: "mm" } }), messages: [...ASK, { role: "assistant", text: "A." }, { role: "user", text: "B?" }] },
  );
  assert.equal(calls[0].url, "https://generativelanguage.googleapis.com/v1beta/models/gemini-2.5-pro:generateContent");
  assert.deepEqual(calls[0].body.contents.map((content) => content.role), ["user", "model", "user"]);
  assert.deepEqual(calls[1].body.contents.at(-1).parts, [
    { functionResponse: { id: "fc_1", name: "cad_lint", response: { result: [{ rule: "layer0" }] } } },
    { functionResponse: { name: "cad_info", response: { unit: "mm" } } },
  ]);
});

test("Gemini: an answer without parts is an error event naming the reason", async () => {
  const { result, events } = await run("gemini", [{ body: { promptFeedback: { blockReason: "SAFETY" } } }]);
  assert.deepEqual(result, { text: "", turns: 1 });
  assert.deepEqual(events, [{ type: "error", message: "Gemini returned no answer (SAFETY)" }]);
});

test("a tool result over 24,000 characters goes to the model as a truncated preview", async () => {
  const big = { text: "x".repeat(30_000) };
  const raw = JSON.stringify(big);
  const edge = { text: "y".repeat(24_000 - 11) };
  assert.equal(JSON.stringify(edge).length, 24_000);
  const { calls, events } = await run(
    "openai",
    [openaiCalls(["a", "cad_info", {}], ["b", "cad_takeoff", {}]), openaiText("ok")],
    { tool: (name) => ({ json: name === "cad_info" ? big : edge }) },
  );
  const [cut, whole] = calls[1].body.input.filter((item) => item.type === "function_call_output").map((item) => item.output);
  assert.equal(cut, JSON.stringify({ truncated: true, preview: raw.slice(0, 23_800) }));
  assert.ok(cut.length <= 24_000, String(cut.length));
  assert.equal(whole, JSON.stringify(edge));
  assert.equal(events[1].summary, `${raw.length} chars (truncated)`);
  assert.equal(events[3].summary, "24000 chars");
});

test("a preview that grows when escaped is shortened until the result fits 24,000 characters", async () => {
  const layers = Array.from({ length: 900 }, (_, i) => ({ layer: `A-WALL-${i}`, type: "LWPOLYLINE", note: "벽체 \\ 😀" }));
  const raw = JSON.stringify({ layers });
  assert.ok(JSON.stringify({ truncated: true, preview: raw.slice(0, 23_800) }).length > 27_000);
  const { calls } = await run("openai", [openaiCalls(["a", "cad_info", {}]), openaiText("ok")], { tool: () => ({ json: { layers } }) });
  const text = calls[1].body.input.at(-1).output;
  const { truncated, preview } = JSON.parse(text);
  assert.ok(text.length <= 24_000 && text.length > 20_000, String(text.length));
  assert.equal(truncated, true);
  assert.ok(raw.startsWith(preview));
});

test("the same truncated preview reaches Anthropic and Gemini", async () => {
  const big = { rows: Array.from({ length: 4000 }, (_, i) => i * 1000) };
  const preview = JSON.stringify(big).slice(0, 23_800);
  const tool = () => ({ json: big });
  const a = await run("anthropic", [claude("tool_use", { type: "tool_use", id: "t", name: "cad_info", input: {} }), claude("end_turn", { type: "text", text: "ok" })], { tool });
  assert.deepEqual(JSON.parse(a.calls[1].body.messages.at(-1).content[0].content[0].text), { truncated: true, preview });
  const g = await run("gemini", [gemini({ functionCall: { name: "cad_info", args: {} } }), gemini({ text: "ok" })], { tool });
  assert.deepEqual(g.calls[1].body.contents.at(-1).parts[0].functionResponse.response, { truncated: true, preview });
});

test("aborting during a tool stops the run with the signal's reason and no further request", async () => {
  const controller = new AbortController();
  const { fetchImpl, calls } = fakeFetch([openaiCalls(["a", "cad_info", {}], ["b", "cad_lint", {}]), openaiText("never")]);
  const events = [];
  const ran = [];
  await assert.rejects(
    runByokAgent({
      provider: "openai",
      apiKey: "sk-test",
      messages: ASK,
      fetchImpl,
      signal: controller.signal,
      onEvent: (event) => events.push(event),
      executeTool: async (name) => {
        ran.push(name);
        controller.abort();
        throw new Error("viewer closed");
      },
    }),
    { name: "AbortError" },
  );
  assert.equal(calls.length, 1);
  assert.deepEqual(ran, ["cad_info"]);
  assert.deepEqual(events, [{ type: "tool_start", name: "cad_info", args: {} }]);
});

test("aborting during a request rejects with the abort, and an aborted signal sends nothing", async () => {
  const controller = new AbortController();
  const events = [];
  let seen;
  const pending = runByokAgent({
    provider: "anthropic",
    apiKey: "sk-test",
    messages: ASK,
    executeTool: async () => ({ json: {} }),
    signal: controller.signal,
    onEvent: (event) => events.push(event),
    fetchImpl: (url, init) =>
      new Promise((resolve, reject) => {
        seen = init.signal;
        init.signal.addEventListener("abort", () => reject(init.signal.reason));
      }),
  });
  controller.abort();
  await assert.rejects(pending, { name: "AbortError" });
  assert.equal(seen, controller.signal);
  assert.deepEqual(events, []);

  const { fetchImpl, calls } = fakeFetch([]);
  await assert.rejects(
    runByokAgent({ provider: "gemini", apiKey: "k", messages: ASK, executeTool: async () => ({ json: {} }), fetchImpl, signal: controller.signal }),
    { name: "AbortError" },
  );
  assert.equal(calls.length, 0);
});

test("HTTP 401 rejects with the provider's message after an error event", async () => {
  const bodies = {
    openai: { error: { message: "Incorrect API key provided: sk-test.", type: "invalid_request_error", code: "invalid_api_key" } },
    anthropic: { type: "error", error: { type: "authentication_error", message: "invalid x-api-key" } },
    gemini: { error: { code: 401, message: "API key not valid. Please pass a valid API key.", status: "UNAUTHENTICATED" } },
  };
  for (const [provider, body] of Object.entries(bodies)) {
    const { fetchImpl, calls } = fakeFetch([{ status: 401, body }]);
    const events = [];
    await assert.rejects(
      runByokAgent({ provider, apiKey: "sk-test", messages: ASK, executeTool: assert.fail, fetchImpl, onEvent: (event) => events.push(event) }),
      { name: "Error", message: body.error.message },
    );
    assert.equal(calls.length, 1);
    assert.deepEqual(events, [{ type: "error", message: body.error.message }]);
  }
});

test("an error status without a JSON message reads HTTP <status>, and a network failure keeps its message", async () => {
  for (const [reply, message] of [
    [{ status: 502, body: "<html>Bad Gateway</html>" }, "HTTP 502"],
    [{ status: 429, body: { error: "slow down" } }, "HTTP 429"],
    [() => { throw new TypeError("Failed to fetch"); }, "Failed to fetch"],
  ]) {
    const events = [];
    await assert.rejects(
      runByokAgent({ provider: "openai", apiKey: "k", messages: ASK, executeTool: assert.fail, fetchImpl: fakeFetch([reply]).fetchImpl, onEvent: (event) => events.push(event) }),
      { message },
    );
    assert.deepEqual(events, [{ type: "error", message }]);
  }
});

test("maxTurns ends a model that keeps calling tools, and onEvent is optional", async () => {
  const again = () => openaiCalls(["a", "cad_viewer_state", {}]);
  const { result, calls, events } = await run("openai", [again(), again(), again()], { maxTurns: 3 });
  assert.deepEqual(result, { text: "", turns: 3 });
  assert.equal(calls.length, 3);
  assert.deepEqual(events.at(-1), { type: "error", message: "stopped after 3 turns without a final answer" });

  const quiet = await run("openai", [again(), openaiText("ok")], { onEvent: undefined });
  assert.deepEqual(quiet.result, { text: "ok", turns: 2 });
});

test("the default maxTurns lets a long review make 24 requests", async () => {
  const again = () => openaiCalls(["a", "cad_viewer_state", {}]);
  const { result, calls, events } = await run("openai", Array.from({ length: 24 }, again));
  assert.deepEqual(result, { text: "", turns: 24 });
  assert.equal(calls.length, 24);
  assert.deepEqual(events.at(-1), { type: "error", message: "stopped after 24 turns without a final answer" });
});

test("OpenAI Responses API: incomplete and refusal replies keep text, report the error, and run no tool calls", async () => {
  const cut = {
    body: {
      status: "incomplete",
      incomplete_details: { reason: "max_output_tokens" },
      output: [
        { id: "msg_0", type: "message", role: "assistant", content: [{ type: "output_text", text: "Review so far: 12 layers changed." }] },
        { id: "fc_0", type: "function_call", call_id: "a", name: "cad_diff", arguments: '{"section": "text_ch' },
      ],
    },
  };
  const { result, calls, events, toolCalls } = await run("openai", [cut]);
  assert.deepEqual(result, { text: "Review so far: 12 layers changed.", turns: 1 });
  assert.equal(calls.length, 1);
  assert.deepEqual(toolCalls, []);
  assert.deepEqual(events, [
    { type: "text", text: "Review so far: 12 layers changed." },
    { type: "error", message: "Model stopped before finishing (incomplete: max_output_tokens)" },
  ]);
  assert.equal("max_tokens" in calls[0].body, false);

  const refused = await run("openai", [
    {
      body: {
        status: "completed",
        output: [{ id: "msg_0", type: "message", role: "assistant", content: [{ type: "refusal", refusal: "Cannot assist." }] }],
      },
    },
  ]);
  assert.deepEqual(refused.events, [{ type: "error", message: "Cannot assist." }]);
});

test("Anthropic adapts max_tokens for legacy Claude 3/3.5 models and Gemini stops cleanly on MAX_TOKENS", async () => {
  const h3 = await run("anthropic", [claude("end_turn", { type: "text", text: "ok" })], { model: "claude-3-haiku-20240307" });
  assert.equal(h3.calls[0].body.max_tokens, 4096);
  const h35 = await run("anthropic", [claude("end_turn", { type: "text", text: "ok" })], { model: "claude-3-5-haiku-20241022" });
  assert.equal(h35.calls[0].body.max_tokens, 8192);
  const gCut = await run("gemini", [
    { body: { candidates: [{ finishReason: "MAX_TOKENS", content: { role: "model", parts: [{ text: "Halfway." }, { functionCall: { name: "cad_lint", args: {} } }] } }] } },
  ]);
  assert.deepEqual(gCut.toolCalls, []);
  assert.deepEqual(gCut.events, [
    { type: "text", text: "Halfway." },
    { type: "error", message: "Gemini stopped at the output token limit (MAX_TOKENS)" },
  ]);
});

/** The /api/info of a Diff tab as src/workspace.rs writes it: 602 text changes, 12 layers of which 9 changed, and quantity deltas. */
function diffInfo() {
  const counts = (i) => ({ unchanged: 100 + i, added: i % 4, removed: i % 3, modified: i === 7 ? 40 : 0, layer_changed: 0 });
  return {
    file: "plan-rev-b.dxf",
    old_file: "plan-rev-a.dxf",
    diff_mode: true,
    unit: "mm",
    layers: [{ name: "A-WALL", color: "#ffffff", visible: true }],
    diff_layers: Array.from({ length: 12 }, (_, i) => ({ name: `L-${i}`, color: "#999999", visible: true })),
    diff_summary: { unchanged: 1266, added: 18, removed: 12, modified: 40, layer_changed: 0 },
    diff_by_layer: Array.from({ length: 12 }, (_, i) => ({ ...counts(i), layer: `L-${i}` })),
    takeoff_delta: {
      old_file: "plan-rev-a.dxf",
      new_file: "plan-rev-b.dxf",
      out_unit: "m",
      delta_block_instances: -3,
      delta_length: 12.5,
      delta_area: -4.25,
      blocks: [
        { block_name: "DOOR", layer: "A-DOOR", old_count: 8, new_count: 8, delta: 0 },
        { block_name: "VALVE", layer: "M-PIPE", old_count: 4, new_count: 2, delta: -2 },
        { block_name: "LAMP", layer: "E-LITE", old_count: 9, new_count: 14, delta: 5 },
        { block_name: "SINK", layer: "P-FIXT", old_count: 6, new_count: 0, delta: -6 },
      ],
      layers: [
        { layer: "A-WALL", old_length: 100, new_length: 100, delta_length: 0, old_area: 50, new_area: 50, delta_area: 0 },
        { layer: "M-PIPE", old_length: 40, new_length: 30.5, delta_length: -9.5, old_area: 0, new_area: 0, delta_area: 0 },
        { layer: "A-FLOR", old_length: 0, new_length: 0, delta_length: 0, old_area: 20, new_area: 15.75, delta_area: -4.25 },
        { layer: "E-CABL", old_length: 10, new_length: 32, delta_length: 22, old_area: 0, new_area: 0, delta_area: 0 },
        { layer: "A-SLAB", old_length: 0, new_length: 0, delta_length: 0, old_area: 9, new_area: 9.5, delta_area: 0.5 },
      ],
    },
    clusters: Array.from({ length: 31 }, (_, i) => ({ id: i, min_x: i * 100, min_y: 0, max_x: i * 100 + 80, max_y: 60, count: 31 - i })),
    text_changes: Array.from({ length: 602 }, (_, i) => ({
      kind: i % 2 ? "DIM" : "MTEXT",
      cluster_id: i % 31,
      layer: `A-ANNO-${i % 12}`,
      old_text: `기존 치수 ${1000 + i} — beam schedule note`,
      new_text: `변경 치수 ${1250 + i} — beam schedule note`,
      x: 1234.5 + i,
      y: 987.25,
      bbox: { min_x: 1200 + i, min_y: 980, max_x: 1300 + i, max_y: 995 },
    })),
  };
}

test("formatDiffResult: the overview of a large diff fits a tool result, with the largest changes first and totals beside them", () => {
  const info = diffInfo();
  // What the page answered before paging does not fit.
  assert.ok(JSON.stringify(info.text_changes).length > 24_000);
  const overview = formatDiffResult(info);
  assert.ok(JSON.stringify(overview).length < 24_000, String(JSON.stringify(overview).length));
  assert.deepEqual(Object.keys(overview), [
    "diff_mode", "old_file", "new_file", "unit", "summary", "takeoff",
    "by_layer_total", "by_layer", "takeoff_layers_total", "takeoff_layers", "takeoff_blocks_total", "takeoff_blocks",
    "clusters_total", "clusters", "text_changes_total", "text_changes",
  ]);
  assert.deepEqual(
    [overview.diff_mode, overview.old_file, overview.new_file, overview.unit, overview.summary],
    [true, "plan-rev-a.dxf", "plan-rev-b.dxf", "mm", info.diff_summary],
  );
  assert.deepEqual(overview.takeoff, {
    out_unit: "m", delta_block_instances: -3, delta_length: 12.5, delta_area: -4.25, changed_layer_rows: 4, changed_block_rows: 3,
  });
  // L-0 neither gained nor lost anything; L-7 changed most.
  assert.equal(overview.by_layer_total, 11);
  assert.equal(overview.by_layer.length, 11);
  assert.deepEqual(overview.by_layer[0], { unchanged: 107, added: 3, removed: 1, modified: 40, layer_changed: 0, layer: "L-7" });
  const changed = overview.by_layer.map((row) => row.added + row.removed + row.modified + row.layer_changed);
  assert.deepEqual(changed, [...changed].sort((a, b) => b - a));
  assert.ok(changed.every((n) => n > 0));
  // By length first, then by area, whichever way they went.
  assert.deepEqual(overview.takeoff_layers.map((row) => row.layer), ["E-CABL", "M-PIPE", "A-FLOR", "A-SLAB"]);
  assert.deepEqual(overview.takeoff_blocks.map((row) => [row.block_name, row.delta]), [["SINK", -6], ["LAMP", 5], ["VALVE", -2]]);
  assert.deepEqual([overview.clusters_total, overview.clusters.length], [31, 20]);
  assert.deepEqual([overview.text_changes_total, overview.text_changes.length], [602, 20]);
  assert.deepEqual(overview.text_changes, info.text_changes.slice(0, 20));
  // The layer list of the page is not part of the answer.
  assert.equal("diff_layers" in overview, false);
  // The drawing that was read is left as it was.
  assert.deepEqual(info.diff_by_layer.map((row) => row.layer), Array.from({ length: 12 }, (_, i) => `L-${i}`));
});

test("formatDiffResult: a section is paged 20 rows at a time from its offset", () => {
  const info = diffInfo();
  const page = formatDiffResult(info, { section: "text_changes", offset: 20 });
  assert.deepEqual(Object.keys(page), ["diff_mode", "section", "offset", "total", "rows"]);
  assert.deepEqual([page.diff_mode, page.section, page.offset, page.total], [true, "text_changes", 20, 602]);
  assert.deepEqual(page.rows, info.text_changes.slice(20, 40));
  assert.ok(JSON.stringify(page).length < 24_000);
  assert.equal(formatDiffResult(info, { section: "text_changes", offset: 600 }).rows.length, 2);
  assert.deepEqual(formatDiffResult(info, { section: "text_changes", offset: 620 }).rows, []);
  // Without an offset a section starts at its first row, sorted and filtered as in the overview.
  const layers = formatDiffResult(info, { section: "by_layer" });
  assert.deepEqual([layers.offset, layers.total, layers.rows[0].layer], [0, 11, "L-7"]);
  assert.deepEqual(formatDiffResult(info, { section: "clusters", offset: 20 }).rows.map((row) => row.id), [20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30]);
  assert.deepEqual(formatDiffResult(info, { section: "takeoff_blocks" }).rows.map((row) => row.block_name), ["SINK", "LAMP", "VALVE"]);
  assert.throws(() => formatDiffResult(info, { section: "layers" }), /unknown section: layers/);
});

test("formatDiffResult: a drawing that is not compared answers with empty sections", () => {
  const overview = formatDiffResult({ file: "plan.dxf", diff_mode: false, unit: "mm" });
  assert.deepEqual(
    [overview.diff_mode, overview.old_file, overview.summary, overview.takeoff],
    [false, null, null, null],
  );
  for (const section of ["by_layer", "takeoff_layers", "takeoff_blocks", "clusters", "text_changes"]) {
    assert.deepEqual([overview[`${section}_total`], overview[section]], [0, []]);
  }
});

test("keys are kept per provider in the storage given, trimmed, and an empty key forgets", () => {
  const storage = fakeStorage();
  assert.equal(loadByokKey("openai", storage), "");
  saveByokKey("openai", "  sk-openai \n", storage);
  saveByokKey("anthropic", "sk-ant", storage);
  assert.deepEqual([...storage.items], [["cad.byok.key.openai", "sk-openai"], ["cad.byok.key.anthropic", "sk-ant"]]);
  assert.equal(loadByokKey("openai", storage), "sk-openai");
  assert.equal(loadByokKey("anthropic", storage), "sk-ant");
  assert.equal(loadByokKey("gemini", storage), "");

  saveByokKey("openai", "", storage);
  assert.equal(loadByokKey("openai", storage), "");
  saveByokKey("anthropic", "   ", storage);
  assert.deepEqual([...storage.items], []);
  assert.deepEqual(storage.log.slice(-2), ["get cad.byok.key.openai", "remove cad.byok.key.anthropic"]);
});

test("the default storage is sessionStorage, and localStorage is never read", (t) => {
  const saved = ["sessionStorage", "localStorage"].map((name) => [name, Object.getOwnPropertyDescriptor(globalThis, name)]);
  t.after(() => {
    for (const [name, descriptor] of saved) {
      if (descriptor) Object.defineProperty(globalThis, name, descriptor);
      else delete globalThis[name];
    }
  });
  const session = fakeStorage();
  let localReads = 0;
  Object.defineProperty(globalThis, "sessionStorage", { configurable: true, get: () => session });
  Object.defineProperty(globalThis, "localStorage", { configurable: true, get: () => ((localReads += 1), fakeStorage()) });

  saveByokKey("gemini", "AIza-test");
  assert.equal(loadByokKey("gemini"), "AIza-test");
  assert.deepEqual([...session.items], [["cad.byok.key.gemini", "AIza-test"]]);
  saveByokKey("gemini", "");
  assert.equal(loadByokKey("gemini"), "");
  assert.equal(localReads, 0);
});

test("storage that is missing or throws reads as no key and saves nothing", (t) => {
  const refuse = () => {
    throw new DOMException("The operation is insecure.", "SecurityError");
  };
  const throwing = { getItem: refuse, setItem: refuse, removeItem: refuse };
  assert.equal(loadByokKey("openai", throwing), "");
  assert.doesNotThrow(() => saveByokKey("openai", "sk", throwing));
  assert.doesNotThrow(() => saveByokKey("openai", "", throwing));
  assert.equal(loadByokKey("openai", null), "");
  assert.doesNotThrow(() => saveByokKey("openai", "sk", null));

  // A browser with site data blocked throws from the sessionStorage getter itself.
  const descriptor = Object.getOwnPropertyDescriptor(globalThis, "sessionStorage");
  t.after(() => {
    if (descriptor) Object.defineProperty(globalThis, "sessionStorage", descriptor);
    else delete globalThis.sessionStorage;
  });
  Object.defineProperty(globalThis, "sessionStorage", { configurable: true, get: refuse });
  assert.equal(loadByokKey("openai"), "");
  assert.doesNotThrow(() => saveByokKey("openai", "sk"));
});

test("markdown parser splits headings, lists, fenced code, paragraphs, and inline styles safely", () => {
  const blocks = parseMarkdownBlocks("## Shape\n\n- **L-bracket** with `demo-bracket.step`\n- *Two* holes\n\n1. First\n2. Second\n\n```txt\n<script>alert(1)</script>\n```");
  assert.deepEqual(blocks, [
    { type: "heading", text: "Shape" },
    { type: "ul", items: ["**L-bracket** with `demo-bracket.step`", "*Two* holes"] },
    { type: "ol", items: ["First", "Second"] },
    { type: "codeblock", text: "<script>alert(1)</script>" },
  ]);
  assert.deepEqual(parseInlineMarkdown("**bold** and `**code**` and *em* and **`file.dxf` check**"), [
    { type: "strong", text: "bold" },
    { type: "text", text: " and " },
    { type: "code", text: "**code**" },
    { type: "text", text: " and " },
    { type: "em", text: "em" },
    { type: "text", text: " and " },
    { type: "strong", children: [{ type: "code", text: "file.dxf" }, { type: "text", text: " check" }] },
  ]);
});

test("markdown parser parses GFM tables, horizontal rules, and blockquotes cleanly", () => {
  const md = [
    "Summary:",
    "| Element | Dimensions |",
    "| :--- | ---: |",
    "| **Deck** | `130 × 12 m` |",
    "| Pylons | 48 m |",
    "---",
    "> Verified `0` lint findings.",
  ].join("\n");
  assert.deepEqual(parseMarkdownBlocks(md), [
    { type: "p", text: "Summary:" },
    {
      type: "table",
      headers: ["Element", "Dimensions"],
      rows: [
        ["**Deck**", "`130 × 12 m`"],
        ["Pylons", "48 m"],
      ],
    },
    { type: "hr" },
    { type: "quote", text: "Verified `0` lint findings." },
  ]);
});

test("detectByokProvider identifies OpenAI, Anthropic, Gemini, and OpenRouter prefixes without guessing", () => {
  assert.equal(detectByokProvider("sk-ant-api03-abc"), "anthropic");
  assert.equal(detectByokProvider("sk-or-v1-xyz"), "openrouter");
  assert.equal(detectByokProvider("AIzaSyD12345"), "gemini");
  assert.equal(detectByokProvider("sk-proj-999"), "openai");
  assert.equal(detectByokProvider("sk-legacy"), "openai");
  assert.equal(detectByokProvider("custom-unknown-token"), null);
  assert.equal(detectByokProvider("   "), null);
});

test("listByokModels auto-detects provider, queries only that endpoint, and filters callable models", async () => {
  const seen = [];
  const mock = (body, status = 200) => async (url, init) => {
    seen.push({ url, method: init.method, headers: init.headers });
    return new Response(JSON.stringify(body), { status });
  };

  // OpenAI: filters out embeddings/audio/tts, pins defaultModel first
  const oa = await listByokModels({
    apiKey: "sk-proj-test",
    fetchImpl: mock({
      data: [
        { id: "text-embedding-3-large", created: 999 },
        { id: "whisper-1", created: 998 },
        { id: "gpt-4.1", created: 200 },
        { id: "gpt-5.2", created: 150 },
        { id: "o4-mini", created: 300 },
        { id: "gpt-4o-realtime-preview", created: 400 },
      ],
    }),
  });
  assert.equal(oa.provider, "openai");
  assert.deepEqual(oa.models.map((m) => m.id), ["gpt-5.2", "o4-mini", "gpt-4.1"]);
  assert.equal(seen.at(-1).url, "https://api.openai.com/v1/models");
  assert.equal(seen.at(-1).headers.Authorization, "Bearer sk-proj-test");

  // Anthropic: includes direct browser access header & display names
  const an = await listByokModels({
    apiKey: "sk-ant-test",
    fetchImpl: mock({ data: [{ id: "claude-sonnet-4-6", display_name: "Claude Sonnet 4.6" }] }),
  });
  assert.equal(an.provider, "anthropic");
  assert.deepEqual(an.models, [{ id: "claude-sonnet-4-6", label: "Claude Sonnet 4.6" }]);
  assert.equal(seen.at(-1).headers["anthropic-dangerous-direct-browser-access"], "true");

  // Gemini: strips models/ prefix and filters to generateContent gemini chat models
  const gm = await listByokModels({
    apiKey: "AIza-test",
    fetchImpl: mock({
      models: [
        { name: "models/gemini-2.5-pro", displayName: "Gemini 2.5 Pro", supportedGenerationMethods: ["generateContent"] },
        { name: "models/gemini-embedding-001", displayName: "Embed", supportedGenerationMethods: ["embedContent"] },
        { name: "models/imagen-3", displayName: "Imagen", supportedGenerationMethods: ["predict"] },
      ],
    }),
  });
  assert.equal(gm.provider, "gemini");
  assert.deepEqual(gm.models, [{ id: "gemini-2.5-pro", label: "Gemini 2.5 Pro" }]);
  assert.equal(seen.at(-1).headers["x-goog-api-key"], "AIza-test");

  // OpenRouter: queries /models/user and keeps tool-capable models
  const or = await listByokModels({
    apiKey: "sk-or-v1-test",
    fetchImpl: mock({
      data: [
        { id: "deepseek/deepseek-v4.1-flash-1214", name: "DeepSeek V4.1 Flash", supported_parameters: ["tools", "temperature"] },
        { id: "some/no-tools-model", name: "No Tools", supported_parameters: ["temperature"] },
      ],
    }),
  });
  assert.equal(or.provider, "openrouter");
  assert.deepEqual(or.models, [{ id: "deepseek/deepseek-v4.1-flash-1214", label: "DeepSeek V4.1 Flash" }]);
  assert.equal(seen.at(-1).url, "https://openrouter.ai/api/v1/models/user");

  // Unrecognized prefix without manual provider makes ZERO network calls (no key spraying!)
  const countBefore = seen.length;
  await assert.rejects(() => listByokModels({ apiKey: "mystery-key", fetchImpl: mock({}) }), /choose a provider/i);
  assert.equal(seen.length, countBefore);
});
