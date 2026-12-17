insert into tt values (4, 'a', 1, 1, '{x}') returning jsonb_build_object('tag', tag, 'qty', qty, 'score', score, 'tags', tags) as doc
