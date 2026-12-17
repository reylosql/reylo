insert into tw values (100006, 'a', null, 1, '{x}') returning jsonb_build_object('s', (select jsonb_agg(k.qty) from tw k), 'u', (select jsonb_agg(u.tag) from t u)) as doc
