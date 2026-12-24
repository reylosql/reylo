select price / :n as each, price * :rate as rated, (select sum(price) from stays) / :people as share, price / 2 as half from stays
