select array(select g.a) as arr from g group by rollup (g.a)
