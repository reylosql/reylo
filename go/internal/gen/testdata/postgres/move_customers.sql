update customers c set home = m.home, past = m.past
from :moves::rows(id bigint not null, home address not null, past address[] not null) as m
where c.id = m.id
