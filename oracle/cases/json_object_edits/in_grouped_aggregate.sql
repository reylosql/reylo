select a.bucket, jsonb_agg(to_jsonb(a) - 'bucket') as docs from amounts a group by a.bucket
