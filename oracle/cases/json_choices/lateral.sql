select x.doc from item i cross join lateral (select case when i.id > 1 then jsonb_build_object('n', i.id) else jsonb_build_array(i.tag) end as doc) x
