with w as (insert into r values (1, 'a', 1, 1, '{x}') returning jsonb_build_object('tag', tag, 'x', tag || '', 'k', 'x'::text || 'y') as doc) select doc from w
