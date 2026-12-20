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
        projectService: { allowDefaultProject: ["eslint.config.mjs"] },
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
      "@typescript-eslint/typedef": [
        "error",
        {
          arrowParameter: true,
          parameter: true,
          memberVariableDeclaration: true,
          propertyDeclaration: true,
        },
      ],
    },
  },
  { files: ["web/src/**/*.test.ts"], ...vitest.configs.recommended },
);
