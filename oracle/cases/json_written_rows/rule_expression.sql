insert into ruled values (1, 2) returning v + 0 as x, jsonb_build_object('w', v + 0, 'v', v) as doc
