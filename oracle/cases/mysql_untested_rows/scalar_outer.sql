select (select concat(d, count(*)) from other e where d = 'k') as x from docs
