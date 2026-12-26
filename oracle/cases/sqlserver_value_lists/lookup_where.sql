select live, coalesce(live, 2) as l from orgs where id = :id and live = 1
