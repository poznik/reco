# Движок расшифровки собирается с библиотеками Visual C++ внутри: в чистой Windows их нет.
set(CMAKE_MSVC_RUNTIME_LIBRARY "MultiThreaded" CACHE STRING "" FORCE)
