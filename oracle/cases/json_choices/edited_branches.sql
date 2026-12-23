select case when id % 2 = 0 then to_jsonb(i) - 'raw' - 'cost' else jsonb_build_object('id', id) || jsonb_build_object('note', note) end as doc from item i
