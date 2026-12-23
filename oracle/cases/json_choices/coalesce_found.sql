select coalesce((select jsonb_build_object('label', e.label) from extra e where e.item_id = i.id order by e.id limit 1), jsonb_build_object('missing', i.id)) as doc from item i
