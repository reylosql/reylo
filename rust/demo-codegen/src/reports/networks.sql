select id, addr, net from hosts where addr <<= :within order by id
