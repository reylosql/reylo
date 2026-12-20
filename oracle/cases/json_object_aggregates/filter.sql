select bucket, jsonb_object_agg(tag, note) filter (where note is not null) as notes, jsonb_object_agg(tag, note) filter (where id > 100) as none from items group by bucket
