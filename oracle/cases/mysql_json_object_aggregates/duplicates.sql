select json_objectagg(bucket, tag) as last_key from items
