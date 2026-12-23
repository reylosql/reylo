select json_arrayagg(doc->>'$.kind') as ks, json_objectagg(id, doc->'$.kind') as m, max(doc->>'$.kind') as mx, json_object('a', json_arrayagg(doc->'$.sub.plan')) as o from t where id < :lim
