with d as (select count(*) as n, jsonb_agg(json_array(select tag from holdings where owner_id = o.id)) as tags from owners o) select d.n, d.tags from d
