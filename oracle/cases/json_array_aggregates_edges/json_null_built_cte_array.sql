with c as (select h.owner_id, jsonb_agg(h.doc) as docs from holdings h group by h.owner_id) select jsonb_agg_strict(c.docs) as all_docs, json_arrayagg(c.docs) as sql_json_docs from c
