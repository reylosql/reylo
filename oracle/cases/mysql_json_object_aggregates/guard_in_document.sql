select bucket, json_object('k', coalesce(json_objectagg(tag, cost), 'x')) as text_guard, json_object('k', ifnull(json_objectagg(tag, cost), json_object())) as object_guard from items group by bucket
