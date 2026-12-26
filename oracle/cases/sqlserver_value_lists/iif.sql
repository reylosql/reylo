select iif(live = 1, 'on', 'off') as s, choose(1, 'a', 'b') as c from orgs
