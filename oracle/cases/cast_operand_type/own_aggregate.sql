select coalesce(agg_last(flag), 'true')::boolean as b, count(*) as c from docs
