select (select case when e.size > 1 then jsonb_build_object('big', e.label) else jsonb_build_object('small', e.size) end from extra e where e.item_id = i.id order by e.id limit 1) as doc from item i
