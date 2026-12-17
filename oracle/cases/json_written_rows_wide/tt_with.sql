with w as (insert into tt values (9, 'a', 1, 1, '{x}') returning *) select jsonb_build_object('tag', w.tag, 'x', w.tag || '', 'tags', w.tags) as doc, w.tag || '' as y from w
