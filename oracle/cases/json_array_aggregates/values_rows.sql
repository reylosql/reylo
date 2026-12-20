select json_arrayagg(x.n) as ns, json_agg_strict(x.n) as strict_ns from (values (1), (null)) x(n)
