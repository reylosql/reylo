select distinct on (live) live, status from orgs where status <> 'gone' order by live, id
