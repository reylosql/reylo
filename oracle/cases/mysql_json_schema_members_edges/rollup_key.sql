select doc->>'$.kind' as k, count(*) as n from t group by doc->>'$.kind' with rollup
