select o.id, (select jsonb_agg(json_array(select i.kind from items i where i.id = h.id)) from holdings h where h.owner_id = o.id) as kinds from owners o
