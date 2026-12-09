select g.*, array[b] as arr from g group by id, rollup (3)
