select opt->>'$.kind' as k, opt->'$.kind' as j, json_object('k', opt->'$.kind', 'u', opt->>'$.kind') as o from t
