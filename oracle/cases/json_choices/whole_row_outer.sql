select case when e.id is not null then to_jsonb(e) else jsonb_build_object('item', i.id) end as doc from item i left join extra e on e.item_id = i.id
