with w as (insert into ruled values (1, 2) returning v + 0 as x, jsonb_build_object('v', v) as doc) select w.x, w.doc from w
