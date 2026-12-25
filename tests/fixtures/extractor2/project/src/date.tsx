export const LOCALE = "fr";

export function formatDate(input: string) {
  const date = new Date(input);
  return date.toLocaleDateString(LOCALE);
}

export async function load() {
  const { rows } = await query();
  return rows;
}
