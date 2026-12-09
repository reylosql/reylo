select a, string_agg(b, ',' order by b) as s from docs group by a having string_agg(b, ',') is not null
