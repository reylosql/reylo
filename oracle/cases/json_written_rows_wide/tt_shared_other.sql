insert into tt values (10, 'a', 1, 1, '{x}') returning upper(tag) as u, jsonb_build_object('x', tag || '') as doc
