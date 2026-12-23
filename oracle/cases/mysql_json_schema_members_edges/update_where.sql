update t set opt = json_object('kind', 'x') where doc->>'$.kind' = :k
