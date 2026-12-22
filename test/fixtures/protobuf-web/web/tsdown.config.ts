export default {
  entry: ["src/index.ts"],
  format: ["esm"],
  dts: false,
  target: "node26",
  noExternal: [/.*/],
};
