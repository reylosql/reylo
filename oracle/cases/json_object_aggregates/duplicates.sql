select json_object_agg(bucket, tag) as every_key, jsonb_object_agg(bucket, tag) as last_key from items
