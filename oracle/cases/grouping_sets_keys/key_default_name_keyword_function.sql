select current_date, count(*) from g group by rollup ("current_date")
