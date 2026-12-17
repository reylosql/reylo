insert into t values (100008, 'a', 1, 1, '{x}') returning jsonb_build_object('tag', tag, 'qty', qty, 'score', score, 'tags', tags, 'x', tag || '') as doc
