select json_object('path': path.ToString(), 'spot': spot.STAsText()) as doc
from places
