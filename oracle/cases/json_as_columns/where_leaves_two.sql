select plan, jsonb_build_object('plan', plan) as doc from users where plan in ('free', 'paid')
