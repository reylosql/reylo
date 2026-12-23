select t.*, w1.*, t.doc->>'$.kind' as k, w2.xb->>'$.kind' as xk, w2.* from t left join w1 on w1.wa = t.id left join w2 on w2.xa = t.id
