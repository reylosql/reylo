insert into ruled values (1, 2) returning jsonb_build_object('v', v) || jsonb_build_object('id', id) as doc
