select array_agg(doc -> 'pair' -> -1) as a, array_agg(doc['opt'][0]) as b, max(doc #>> '{deep,0,0,k}') as m, jsonb_agg(doc -> 'mix' -> 0) as j, min(doc -> 'pair' ->> 0) as f from docs
