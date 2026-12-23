/** A stylesheet read as text by a test (Vite's `?raw` import). */
declare module "*.css?raw" {
  const text: string;
  export default text;
}
