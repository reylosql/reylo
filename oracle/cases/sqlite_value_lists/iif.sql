select iif(live = 1, status, 'off') as s, ifnull(tier, 'none') as t from orgs
