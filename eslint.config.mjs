import eslint from "@eslint/js";
import vitest from "@vitest/eslint-plugin";
import { defineConfig } from "eslint/config";
import tseslint from "typescript-eslint";

export default defineConfig(
  { ignores: ["web/dist/", "target/", "node_modules/", ".claude/worktrees/"] },
  eslint.configs.recommended,
  tseslint.configs.strictTypeChecked,
  tseslint.configs.stylisticTypeChecked,
  {
    languageOptions: {
      parserOptions: {
        projectService: { allowDefaultProject: ["eslint.config.mjs", "vitest.config.mjs"] },
      },
    },
  },
  {
    rules: {
      "@typescript-eslint/explicit-function-return-type": "error",
      "@typescript-eslint/explicit-module-boundary-types": "error",
      "@typescript-eslint/explicit-member-accessibility": "error",
      // Off: the project types every parameter explicitly (typedef below), defaults included.
      "@typescript-eslint/no-inferrable-types": "off",
      // The variable's annotation carries the type (typedef below), not the constructor or `as const`.
      "@typescript-eslint/consistent-generic-constructors": ["error", "type-annotation"],
      "@typescript-eslint/prefer-as-const": "off",
      "@typescript-eslint/typedef": [
        "error",
        {
          arrowParameter: true,
          parameter: true,
          memberVariableDeclaration: true,
          propertyDeclaration: true,
          variableDeclaration: true,
          arrayDestructuring: true,
          objectDestructuring: true,
          // A function's own signature already types it (parameter and return rules above).
          variableDeclarationIgnoreFunction: true,
        },
      ],
    },
  },
  {
    // Plain JavaScript, which has no place to write a type or an accessibility modifier.
    files: ["scripts/*.mjs"],
    extends: [tseslint.configs.disableTypeChecked],
    languageOptions: {
      globals: {
        Buffer: "readonly",
        URL: "readonly",
        WebSocket: "readonly",
        console: "readonly",
        fetch: "readonly",
        process: "readonly",
        setTimeout: "readonly",
      },
    },
    rules: {
      "@typescript-eslint/explicit-member-accessibility": "off",
      "@typescript-eslint/explicit-function-return-type": "off",
      "@typescript-eslint/explicit-module-boundary-types": "off",
      "@typescript-eslint/typedef": "off",
    },
  },
  { files: ["web/src/**/*.test.ts"], ...vitest.configs.recommended },
);
