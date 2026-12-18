select i.bucket, jsonb_agg_strict(i.doc) as docs, json_arrayagg(i.doc returning jsonb) as sql_json_docs from items i group by i.bucket
