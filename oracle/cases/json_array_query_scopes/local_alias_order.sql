select o.id, (select jsonb_build_object('ones', jsonb_agg(1 order by json_array(select h.id from holdings h)::text)) from holdings x where x.owner_id = o.id) as doc from owners o group by o.id
