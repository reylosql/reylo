select coalesce('01', nullif(null, 1))::text as v, jsonb_build_object('v', coalesce('01', nullif(null, 1))::text) as doc
