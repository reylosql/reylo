insert into tt values (7, 'a', 1, 1, '{x}') returning jsonb_build_object('row', tt, 'j', to_jsonb(tt), 'r', row_to_json(tt)::jsonb) as doc
