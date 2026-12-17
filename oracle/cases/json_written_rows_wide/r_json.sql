insert into r values (1, 'a', 1, 1, '{x}') returning jsonb_build_object('tag', tag, 'qty', qty, 'score', score, 'tags', tags, 'x', tag || '', 'k', 'x'::text || 'y', 'j', to_jsonb(r)) as doc
