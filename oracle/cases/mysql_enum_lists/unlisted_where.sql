select st, coalesce(st, 'none') as shown, json_object('st', st) as built from loose where st in ('open', 'paid')
