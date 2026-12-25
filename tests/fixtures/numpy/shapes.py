"""Views, their order in memory, indices of all kinds and functions that lay arrays out anew."""

import numpy as np


def show(name, *arrays):
    for array in arrays:
        print(name, array.dtype, array.shape, array.strides if array.size else "", array.tolist())


cube = np.arange(24).reshape(2, 3, 4)
show("T", cube.T, cube.T + 1, cube.swapaxes(0, 1) * cube.swapaxes(0, 1), cube.transpose(1, 2, 0).copy())
show("slices", cube[1], cube[:, 1], cube[..., -1], cube[:, ::-1, 1:3], cube[0, :, None], cube[1, 2, ::-2])
show("entries", cube[[1, 0]], cube[:, [2, 0], 1], cube[[0, 1], :, [3, 2]], cube[cube % 5 == 0], cube[:, np.array([True, False, True])])
show("shapes", cube.reshape(4, -1), cube.T.reshape(6, 4), cube.ravel(), cube.T.ravel(), cube[:, :1].squeeze(), np.expand_dims(cube[0], 1))
show("joined", np.concatenate([cube, cube], 1), np.stack([cube[0], cube[1]], -1), np.vstack([cube[0], cube[1]]), np.hstack([cube[0], cube[1]]))
show("columns", np.column_stack([np.arange(3), np.arange(3) * 2.5]), np.dstack([cube[0], cube[1]]))
show("moved", np.roll(cube, 5), np.roll(cube, 1, axis=1), np.tile([1, 2], (2, 2)), np.repeat(cube[0], 2, axis=0), np.flip(cube, 0), np.moveaxis(cube, 0, -1))
show("margins", np.pad(cube[0], 1), np.pad(cube[0], ((1, 0), (0, 2)), constant_values=7), np.pad(np.arange(4), 2, mode="reflect"), np.pad(np.arange(4), 2, mode="edge"))
show("taken", np.take(cube, [0, 2], axis=2), np.where(cube[0] > 4, cube[0], -1), *np.where(cube > 20), *np.nonzero(cube[0] % 2), np.argwhere(cube > 20))
show("grids", *np.meshgrid(np.arange(3), np.arange(2)), *np.mgrid[0:2, 1:4], *np.ogrid[0:3, 0:4], np.eye(3), np.identity(2))
show("ranges", np.arange(5), np.arange(1, 2, 0.3), np.arange(9, 0, -2), np.linspace(0, 1, 7), np.linspace(2, 5, 4, endpoint=False), np.arange(3, dtype=np.uint8))
show("like", np.zeros_like(cube[0].T), np.full((2, 2), 7.5), np.ones(3, dtype=int), np.full_like(cube[0], 3), np.broadcast_to(np.arange(3), (2, 3)))

grid = np.zeros((4, 5), dtype=np.uint8)
grid[1:3, 1:4] = 200
grid[0] = np.arange(5)
grid[:, -1] += 100
grid[grid == 200] = 9
grid[[3, 3], [0, 1]] = [5, 6]
view = grid[1]
view[0] = 77
show("assigned", grid, view)


def change(place, value):
    grid[place] = value


for work in (lambda: change(9, 1), lambda: change(0, [1, 2]), lambda: grid[0, 0, 0], lambda: grid.reshape(3, 3), lambda: grid[9]):
    try:
        work()
    except (IndexError, ValueError) as problem:
        print(type(problem).__name__, problem)
data = cube.astype(np.int16).tobytes()
show("bytes", np.frombuffer(data, dtype=np.int16), np.frombuffer(data, dtype="<i2", count=3, offset=4))
