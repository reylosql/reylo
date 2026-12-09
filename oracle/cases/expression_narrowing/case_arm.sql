select case when j->>'name' is not null then j->>'name' end as n from docs
