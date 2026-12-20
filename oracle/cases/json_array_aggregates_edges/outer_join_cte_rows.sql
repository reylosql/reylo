with s as materialized (select h.id, h.owner_id, h.tag from holdings h) select o.id, jsonb_agg_strict(s) as rows from owners o left join s on s.owner_id = o.id group by o.id
