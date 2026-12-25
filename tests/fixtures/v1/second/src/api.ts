export const { GET } = createHandlers(source);

export const api = {
  url: "/api",
  list() {
    return fetch(api.url);
  },
};

export class Store {
  add() {
    const save = () => 1;
    return save();
  }
}
