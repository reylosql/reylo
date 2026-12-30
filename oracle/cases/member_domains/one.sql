insert into items :item::row(cost price not null, name short_name)
returning cost, name, jsonb_build_object('cost', cost, 'name', name) as doc
