select json_object('d', case when a > 1 then json_object('g', a) else json_array(a) end) as choice, j
from gen indexed by gen_j
