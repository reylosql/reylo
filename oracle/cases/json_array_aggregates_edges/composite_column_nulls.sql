select json_arrayagg(p.p order by p.id) as ps, jsonb_agg_strict(p.p) as strict_ps, json_arrayagg(p.p null on null) as with_nulls from pairs p
