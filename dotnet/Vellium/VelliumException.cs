// SPDX-License-Identifier: MIT
namespace Vellium;

/// <summary>The native runtime could not open or run the window.</summary>
public sealed class VelliumException(string message) : Exception(message);
