(select doc->>'$.kind' as k from t) union all (select note from other)
