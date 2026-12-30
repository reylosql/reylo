select plan, jsonb_build_object('plan', plan) as doc, to_jsonb(u) -> 'plan' as part, (select json_agg(x) from users x where x.plan = 'paid') as others from users u where plan = 'free'
