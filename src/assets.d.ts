// `import x from './file.sh' with { type: 'text' }` (Bun) gives the file's text.
declare module '*.sh' {
  const text: string
  export default text
}
