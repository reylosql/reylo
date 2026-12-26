select code, code::text as t, coalesce(code, 'zz') as z from padded
