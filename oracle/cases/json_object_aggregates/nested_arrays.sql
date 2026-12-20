select bucket, jsonb_object_agg(tag, jsonb_build_array(id, note)) as pairs from items group by bucket
