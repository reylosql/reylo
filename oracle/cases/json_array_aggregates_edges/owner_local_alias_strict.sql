select o.id, (select jsonb_build_object('n', count(*), 'tags', jsonb_agg_strict(json_array(select h.tag from holdings h))) from holdings x where x.owner_id = o.id) as doc from owners o group by o.id
