import test from 'node:test';
import assert from 'node:assert/strict';
import {labeledChildOf} from './descendants.mjs';

const child = labels => ({entry: {agent: {labels}}});

test('only both labels naming the exact parent and host make a labeled child', () => {
  const both = child({'paseo.parent-agent-id': 'p', 'paseo.parent-server-id': 'mac'});
  assert.equal(labeledChildOf(both, 'mac', 'p'), true);
  assert.equal(labeledChildOf(both, 'dev', 'p'), false, 'same agent id on another host');
  assert.equal(labeledChildOf(child({'paseo.parent-agent-id': 'p'}), 'mac', 'p'), false, 'bare id');
  assert.equal(labeledChildOf(child({'collab.by': 'p', 'collab.server': 'mac'}), 'mac', 'p'), false);
  assert.equal(labeledChildOf(child({'parent_agent': 'p'}), 'mac', 'p'), false);
  assert.equal(labeledChildOf(child({}), '', ''), false);
});
