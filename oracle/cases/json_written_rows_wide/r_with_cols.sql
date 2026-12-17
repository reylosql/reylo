with w as (insert into r values (1, 'a', 1, 1, '{x}') returning *) select jsonb_build_object('tag', w.tag, 'x', w.tag || '') as doc from w
