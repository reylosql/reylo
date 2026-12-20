select json_arrayagg(m.m order by m.id) as moods, jsonb_agg_strict(m.m) as strict_moods from moods m
