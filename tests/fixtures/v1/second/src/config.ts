export const LIMIT = 10;
const labels = { ok: "Oui", ko: "Non" };

export function label(ok: boolean) {
  return ok ? labels.ko : labels.ok;
}
