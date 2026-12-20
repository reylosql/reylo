select a.bucket, jsonb_build_object('b', a.bucket) || jsonb_build_object('n', count(*)) as doc from amounts a group by rollup (a.bucket)
