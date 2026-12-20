select json_arrayagg(h.doc -> 'a') as a_values, jsonb_agg_strict(h.doc -> 0) as firsts from holdings h
