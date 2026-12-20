select i.bucket, json_array(select jsonb_build_object('b', i.bucket)) as docs from items i group by rollup (i.bucket)
