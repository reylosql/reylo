select a, max(nullif(a, 'k')) as m from docs group by a having nullif(a, 'k') is not null
