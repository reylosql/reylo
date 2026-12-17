select distinct doc->>'$.kind' as k from t order by k limit 1
