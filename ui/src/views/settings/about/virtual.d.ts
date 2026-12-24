/** Made by `scripts/notices.ts`. */
declare module 'virtual:notices' {
  const load: () => Promise<import('./notices').Notices>;
  export default load;
}
