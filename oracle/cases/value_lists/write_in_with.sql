with w as (update orgs set live = 0 where live = 1 returning status, live) select status, live from w
