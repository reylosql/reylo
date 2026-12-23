select jsonb_build_object('k', case when id > 1 then jsonb_build_object('a', id)::app.jsonb else jsonb_build_object('b', id)::app.jsonb end) as doc from item
