select array(select coalesce(b, 0) from g group by rollup (coalesce)) as arr
