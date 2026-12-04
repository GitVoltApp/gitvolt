import { describe, expect, it } from 'vitest';
import { foldEnds, foldingRanges } from './folds';

/** Each fold's [start, end], 0-based, as the native app's tests write them. */
const folds = (text: string): [number, number][] =>
  foldEnds(text.split('\n'), 4).flatMap((end, i) => (end === null ? [] : [[i, end] as [number, number]]));

describe('folds by indentation', () => {
  it('run over what is indented deeper', () => {
    expect(foldEnds('a {\n    b {\n        c\n\n        d\n    }\n\n    e\n}\nf'.split('\n'), 4)).toEqual([7, 4, null, null, null, null, null, null, null, null]);
  });

  it("a brace on its own line folds from the declaration above", () => {
    expect(folds('class Store\n{\n    public function save(User $user)\n    {\n        $this->db->put($user);\n    }\n}'), 'PSR-12').toEqual([[0, 5], [2, 4]]);
    expect(folds('if (ready)\n{\n    go();\n}\nelse\n{ // not yet\n    wait();\n}'), 'Allman').toEqual([[0, 2], [4, 6]]);
    expect(folds('} else\n{\n    b();\n}')).toEqual([[0, 2]]);
    expect(folds('class Store extends Base\n    implements Saves\n{\n    int n;\n}'), 'over the continuation').toEqual([[0, 3]]);
    expect(folds('namespace Shop\n{\n    [Serializable]\n    public class Cart\n    {\n        int n;\n    }\n}'), 'C#').toEqual([[0, 6], [3, 5]]);
    expect(folds('function save()\n{\n\treturn 1;\n}'), 'a tab indents too').toEqual([[0, 2]]);
  });

  it('other blocks fold as indented', () => {
    expect(folds('function save() {\n    return 1;\n}'), 'K&R').toEqual([[0, 1]]);
    expect(folds('def save(user):\n    if user:\n        put(user)\n    return\n'), 'Python').toEqual([[0, 3], [1, 2]]);
    expect(folds('{\n    "a": 1\n}'), 'nothing above').toEqual([[0, 1]]);
    expect(folds('[\n    {\n        1\n    },\n    {\n        2\n    }\n]'), 'after a closing one').toEqual([[0, 6], [1, 2], [4, 5]]);
    expect(folds('go();\n{\n    scoped();\n}'), 'after a finished statement').toEqual([[1, 2]]);
    expect(folds('// note\n{\n    a;\n}'), 'after a comment').toEqual([[1, 2]]);
    expect(folds('f()\n{\n    {\n        a;\n    }\n}'), 'an inner one, under a brace').toEqual([[0, 4], [2, 3]]);
  });

  it("are Monaco's 1-based ranges", () => {
    expect(foldingRanges(['function save()', '{', '    return 1;', '}'], 4)).toEqual([{ start: 1, end: 3 }]);
  });
});
