select t.doc->>'$.kind' as k, w1.*, json_object('k', t.doc->'$.kind') as o, w2.* from t left join w1 on w1.wa = t.id left join w2 on w2.xa = t.id
