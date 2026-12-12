import eslint from "@eslint/js";
import tseslint from "typescript-eslint";

export default [
  { ignores: ["dist/**", "node_modules/**", "playwright-report/**", "test-results/**", "src/api.generated.ts"] },
  eslint.configs.recommended,
  ...tseslint.configs.recommended,
];
