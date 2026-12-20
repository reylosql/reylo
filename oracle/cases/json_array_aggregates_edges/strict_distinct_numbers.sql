select jsonb_agg_strict(distinct n.big) as bigs, json_agg_strict(distinct n.n) as ns, jsonb_agg_strict(distinct n.f) as fs from nums n
