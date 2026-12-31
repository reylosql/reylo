select id, :budget / total as share, sum(total) over () as every from orders where total > :least
