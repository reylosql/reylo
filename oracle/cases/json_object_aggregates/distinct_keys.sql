select jsonb_object_agg(distinct bucket, bucket) as buckets from items
