insert into tt values (6, 'a', 1, 1, '{x}') returning tag || '' as x, jsonb_build_object('x', tag || '') as doc
