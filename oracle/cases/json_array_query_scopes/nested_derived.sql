select d.tags from (select jsonb_agg(json_array(select h.tag from holdings h where h.owner_id = o.id)) as tags from owners o) d
