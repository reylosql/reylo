select d.x from (select jsonb_agg(json_array(select json_array(select i.kind from items i where i.id = h.id and i.owner_id = o.id)::text from holdings h)) as x from owners o) d
