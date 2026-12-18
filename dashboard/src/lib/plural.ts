/** "1 change", "3 changes". */
export const plural = (n: number, one: string, many = `${one}s`) => `${n} ${n === 1 ? one : many}`;

const names = new Intl.ListFormat("en-GB", { type: "conjunction" });
/** "a", "a and b", "a, b and c". */
export const listNames = (list: string[]) => names.format(list);
